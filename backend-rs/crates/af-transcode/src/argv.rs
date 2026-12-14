//! `ffmpeg` argument inspection, capability inference, and token-boundary render-node rewriting.

use crate::capabilities::{select_render_node, PCI_VENDOR_AMD, PCI_VENDOR_INTEL};
use crate::config::BackendAdaptMode;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Hardware acceleration backend inferred from Jellyfin `ffmpeg` arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HwAccel {
    Vaapi,
    Qsv,
    Cuda,
    OpenCl,
    Vulkan,
    Drm,
}

impl HwAccel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vaapi => "vaapi",
            Self::Qsv => "qsv",
            Self::Cuda => "cuda",
            Self::OpenCl => "opencl",
            Self::Vulkan => "vulkan",
            Self::Drm => "drm",
        }
    }

    /// Priority when choosing the single primary `hwaccel` for mixed pipelines
    /// (for example `-init_hw_device vaapi=va:... -init_hw_device qsv=qs@va` -> `Qsv`).
    const fn primary_rank(self) -> u8 {
        match self {
            Self::Qsv => 6,
            Self::Cuda => 5,
            Self::Vaapi => 4,
            Self::Vulkan => 3,
            Self::OpenCl => 2,
            Self::Drm => 1,
        }
    }
}

impl fmt::Display for HwAccel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Hardware and encoder requirements inferred from a Jellyfin `ffmpeg` invocation.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Capability {
    /// Primary hardware acceleration family required by this job, if any.
    pub hwaccel: Option<HwAccel>,
    /// All distinct hardware acceleration backends referenced in flags, decoders, encoders, or filters.
    pub required_hwaccels: Vec<HwAccel>,
    /// Output video encoder name (e.g. `h264_vaapi`, `hevc_qsv`, `h264_nvenc`, `libx264`, `copy`).
    pub encoder: Option<String>,
    /// Input video decoder name specified before `-i` (normalized lowercase), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decoder: Option<String>,
    /// Distinct hardware-specific filters referenced in video filtergraphs (e.g. `scale_vaapi`, `vpp_qsv`).
    pub filters: Vec<String>,
    /// Distinct `/dev/dri/renderD*` device paths referenced in device-option positions.
    pub render_nodes: Vec<String>,
    /// `true` when the video filtergraph references `tonemap_vaapi` (Intel VA-API VPP only).
    #[serde(default)]
    pub requires_vaapi_tonemap: bool,
    /// `true` when the command requires Vulkan Compute (`libplacebo`, `*_vulkan` filters,
    /// `hwmap`/`hwupload` with `derive_device=vulkan`, or Vulkan device usage without Vulkan Video).
    #[serde(default)]
    pub requires_vulkan_compute: bool,
    /// `true` when the command requires Vulkan Video hardware decode or encode
    /// (`-hwaccel vulkan`, `-hwaccel_output_format vulkan`, or `*_vulkan` codecs).
    #[serde(default)]
    pub requires_vulkan_video: bool,
    /// `true` when the command requires Vulkan Video hardware decode
    /// (`-hwaccel vulkan`, `-hwaccel_output_format vulkan`, or `*_vulkan` input decoder).
    #[serde(default)]
    pub requires_vulkan_video_decode: bool,
    /// `true` when the command requires non-Vulkan hardware video decoding
    /// (`-hwaccel vaapi|qsv|cuda`, `-hwaccel_output_format vaapi|qsv|cuda`, or an input video
    /// decoder ending in `_qsv` or `_cuvid`).
    #[serde(default)]
    pub requires_non_vulkan_hw_decode: bool,
}

fn normalize_hw_decoder_codec(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "h264" | "h264_qsv" | "h264_cuvid" | "h264_vulkan" | "avc" => Some("h264"),
        "hevc" | "hevc_qsv" | "hevc_cuvid" | "hevc_vulkan" | "h265" => Some("hevc"),
        "av1" | "av1_qsv" | "av1_cuvid" | "av1_vulkan" => Some("av1"),
        "vp9" | "vp9_qsv" | "vp9_cuvid" | "vp9_vulkan" => Some("vp9"),
        "vp8" | "vp8_qsv" | "vp8_cuvid" => Some("vp8"),
        "mpeg2" | "mpeg2video" | "mpeg2_qsv" | "mpeg2_cuvid" => Some("mpeg2video"),
        "vc1" | "vc1_qsv" | "vc1_cuvid" => Some("vc1"),
        "mjpeg" | "mjpeg_qsv" | "mjpeg_cuvid" => Some("mjpeg"),
        _ => None,
    }
}

impl Capability {
    /// Returns `true` if the command requires any hardware backend, hardware filter, or render node.
    pub fn requires_hardware(&self) -> bool {
        self.hwaccel.is_some()
            || !self.required_hwaccels.is_empty()
            || !self.filters.is_empty()
            || !self.render_nodes.is_empty()
    }

    /// Returns `true` when the command uses only CPU/software paths.
    pub fn is_software_only(&self) -> bool {
        !self.requires_hardware()
    }

    /// Returns the required encoder name when re-encoding video (ignoring stream-copy `copy`).
    pub fn required_encoder(&self) -> Option<&str> {
        self.encoder
            .as_deref()
            .filter(|enc| !enc.is_empty() && !enc.eq_ignore_ascii_case("copy"))
    }

    /// Returns the normalized base hardware decoder codec (`"av1"`, `"hevc"`, `"h264"`, `"vp9"`,
    /// `"vp8"`, `"mpeg2video"`, `"vc1"`, `"mjpeg"`) when an input video decoder is specified and
    /// hardware decoding is requested.
    pub fn required_hw_decoder(&self) -> Option<&str> {
        let dec = self.decoder.as_deref()?;
        let has_hw_decode = self.requires_hardware()
            && (self
                .required_hwaccels
                .iter()
                .any(|hw| matches!(hw, HwAccel::Vaapi | HwAccel::Qsv | HwAccel::Cuda))
                || self.requires_vulkan_video_decode
                || dec.ends_with("_qsv")
                || dec.ends_with("_cuvid")
                || dec.ends_with("_vulkan"));
        if !has_hw_decode {
            return None;
        }
        normalize_hw_decoder_codec(dec)
    }
}

/// Local-only FFmpeg protocol whitelist enforced on transcode workers.
pub const WORKER_LOCAL_PROTOCOL_WHITELIST: &str = "file,pipe,fd,crypto,data,subfile";

/// Individual FFmpeg protocols allowed on isolated transcode workers.
pub const ALLOWED_LOCAL_PROTOCOLS: &[&str] = &["file", "pipe", "fd", "crypto", "data", "subfile"];

const MAX_PROTOCOL_WRAPPER_DEPTH: usize = 8;

/// FFmpeg protocols that open network connections or local IPC sockets.
const NETWORK_PROTOCOLS: &[&str] = &[
    "http",
    "https",
    "httpproxy",
    "rtsp",
    "rtsps",
    "rtmp",
    "rtmps",
    "rtmpt",
    "rtmpe",
    "rtmpte",
    "rtmpts",
    "librtmp",
    "librtmpe",
    "librtmps",
    "librtmpt",
    "librtmpte",
    "rtp",
    "srtp",
    "prompeg",
    "udp",
    "udplite",
    "tcp",
    "tls",
    "dtls",
    "srt",
    "libsrt",
    "rist",
    "librist",
    "mms",
    "mmsh",
    "mmst",
    "ftp",
    "ftps",
    "sftp",
    "ssh",
    "libssh",
    "smb",
    "libsmbclient",
    "nfs",
    "dav",
    "davs",
    "gopher",
    "gophers",
    "icecast",
    "shout",
    "sctp",
    "unix",
    "zmq",
    "amqp",
    "ipfs",
    "ipns",
    "ws",
    "wss",
    "applehttp",
    "sap",
];

/// Nested FFmpeg wrapper protocols whose inner URL specification must be inspected recursively.
const WRAPPER_PROTOCOLS: &[&str] = &[
    "async", "cache", "crypto", "subfile", "hls", "tee", "md5", "concatf",
];

/// Base local-only FFmpeg protocols that do not wrap another URL.
const LOCAL_BASE_PROTOCOLS: &[&str] = &["file", "pipe", "fd", "data"];

/// Validates an exact Linux DRM render node path (`/dev/dri/renderD<digits>`).
pub fn is_valid_render_node_path(path: &str) -> bool {
    path.strip_prefix("/dev/dri/renderD")
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

const STANDALONE_PROBE_FLAGS: &[&str] = &[
    "-version",
    "-buildconf",
    "-formats",
    "-muxers",
    "-demuxers",
    "-devices",
    "-codecs",
    "-decoders",
    "-encoders",
    "-bsfs",
    "-protocols",
    "-filters",
    "-pix_fmts",
    "-layouts",
    "-sample_fmts",
    "-dispositions",
    "-colors",
    "-hwaccels",
    "-h",
    "-?",
    "-help",
    "--help",
    "-L",
    "-license",
    "-sources",
    "-sinks",
];

/// FFmpeg 6/7 `fftools` (`fftools/opt_common.c` and `fftools/ffmpeg_opt.c`) `OPT_TYPE_BOOL` /
/// `OPT_BOOL` options. These take NO argument (no `HAS_ARG`) and also accept a `-no<name>`
/// negation prefix as well as an optional `:stream_specifier` suffix (FFmpeg's `find_option()`
/// strips `:spec` before looking up `options[]`).
///
/// Every other FFmpeg option (all codec/muxer/demuxer/protocol/filter `AVOption`s via
/// `opt_default()`, `OPT_TYPE_INT`/`FLOAT`/`DOUBLE`/`STRING`/`TIME`/`INT64` fftools options,
/// and FFmpeg 7 file-backed `-/opt` options) consumes the following argv token as its value.
///
/// Verified against FFmpeg 7.1.6 and `jellyfin-ffmpeg` 8.1.3 `fftools`:
/// - `-apad`, `-seek_timestamp`, `-reinit_filter`, `-copypriorss`, `-copytb`, `-apply_cropping`,
///   `-fps_mode`, `-discard`, `-disposition`, `-filter_threads`, `-filter_complex_threads`,
///   `-thread_queue_size`, `-shortest_buf_duration`, `-guess_layout_max`, `-vstats_version`,
///   `-stats_enc_pre`, `-stats_enc_post`, `-stats_mux_pre`, `-drop_changed`,
///   `-filter_buffered_frames`, `-readrate_catchup` all take a value.
/// - `-reconnect`, `-reconnect_streamed`, `-reconnect_at_eof`, `-reconnect_on_network_error`
///   are HTTP protocol `AVOption`s (`AV_OPT_TYPE_BOOL`) and always consume a value on the CLI
///   (e.g. `-reconnect 1`).
const FFTOOLS_BOOL_OPTIONS: &[&str] = &[
    // fftools/opt_common.c
    "hide_banner",
    // fftools/ffmpeg_opt.c — global OPT_TYPE_BOOL options
    "y",
    "n",
    "stats",
    "stdin",
    "ignore_unknown",
    "copy_unknown",
    "recast_media",
    "benchmark",
    "benchmark_all",
    "dump",
    "hex",
    "copyts",
    "start_at_zero",
    "xerror",
    "auto_conversion_filters",
    "debug_ts",
    "print_graphs",
    // fftools/ffmpeg_opt.c — per-file / per-stream OPT_TYPE_BOOL options
    "bitexact",
    "accurate_seek",
    "re",
    "find_stream_info",
    "shortest",
    "copyinkf",
    "vn",
    "an",
    "sn",
    "dn",
    "display_hflip",
    "display_vflip",
    "force_fps",
    "autorotate",
    "autoscale",
    "fix_sub_duration",
    "fix_sub_duration_heartbeat",
];

/// FFmpeg 6/7 `fftools` value-less `OPT_TYPE_FUNC` (without `OPT_FUNC_ARG`) and deprecated
/// no-arg options. Unlike `OPT_TYPE_BOOL`, these do NOT accept a `-no<name>` negation prefix.
const FFTOOLS_VALUELESS_FUNC_OPTIONS: &[&str] = &[
    "report", // fftools/opt_common.c (opt_report)
    "vstats", // fftools/ffmpeg_opt.c (opt_vstats)
    "qphist", // fftools/ffmpeg_opt.c (deprecated no-op)
];

/// Normalizes an `ffmpeg` CLI option flag by stripping any `:stream_specifier` suffix while
/// preserving the leading `-` and keeping `-/opt` file-backed options distinct from inline
/// `-opt` flags.
///
/// Non-options, `"-"`, `"--"`, double-dash long options (`--...`), and inline `=` assignments
/// (`-opt=val` where `=` precedes any `:`) are returned unchanged.
fn base_option_name(flag: &str) -> &str {
    if !flag.starts_with('-') || flag == "-" || flag.starts_with("--") {
        return flag;
    }
    match flag.split_once(':') {
        Some((base, _)) if !base.contains('=') => base,
        _ => flag,
    }
}

/// Returns the `:stream_specifier` portion of an `ffmpeg` CLI option flag, if present
/// (excluding inline `-opt=val` assignments and double-dash options).
fn option_stream_specifier(flag: &str) -> Option<&str> {
    if !flag.starts_with('-') || flag == "-" || flag.starts_with("--") {
        return None;
    }
    let (base, spec) = flag.split_once(':')?;
    if base.contains('=') {
        return None;
    }
    Some(spec)
}

/// Returns `true` when `flag` uses FFmpeg 7/8's file-backed `-/opt[:spec]` syntax whose
/// following argv token is a filesystem path / AVIO URL read as the option's value.
fn is_file_backed_option_flag(flag: &str) -> bool {
    let base = base_option_name(flag);
    base.starts_with("-/") && base.len() > 2 && !base.contains('=')
}

fn spec_targets_video(spec: &str) -> bool {
    spec == "v" || spec.starts_with("v:") || spec == "V" || spec.starts_with("V:")
}

/// Curated set of known value-taking `ffmpeg` CLI options (normalized base names without
/// `:stream_specifier` suffix), combining the pre-F4 allowlist with common Jellyfin 10.10, Silo,
/// and global `fftools` value-taking options.
///
/// Known value-taking options ALWAYS consume their following argv token (so valid trailing global
/// options such as `out.mp4 -loglevel error` never misclassify `"error"` as an output path or
/// corrupt argv in [`apply_ffmpeg_thread_cap`]). Unrecognized non-valueless single-dash flags
/// still default to value-taking in [`option_takes_value`], except when
/// [`would_swallow_final_output`] protects the final positional output token fail-closed.
const KNOWN_VALUE_TAKING_OPTIONS: &[&str] = &[
    // Global / fftools value-taking options
    "-loglevel",
    "-v",
    "-stats_period",
    "-max_error_rate",
    "-abort_on",
    "-timelimit",
    "-cpuflags",
    "-cpucount",
    "-max_alloc",
    "-sdp_file",
    "-progress",
    "-vstats_file",
    "-vstats_version",
    "-print_graphs_file",
    "-print_graphs_format",
    "-init_hw_device",
    "-filter_hw_device",
    "-vaapi_device",
    "-qsv_device",
    "-filter_threads",
    "-filter_complex_threads",
    "-thread_queue_size",
    "-shortest_buf_duration",
    "-guess_layout_max",
    "-filter_buffered_frames",
    "-readrate",
    "-readrate_initial_burst",
    "-readrate_catchup",
    // Core input / output / codec / format / filter / mapping options
    "-i",
    "-f",
    "-c",
    "-codec",
    "-vcodec",
    "-acodec",
    "-scodec",
    "-dcodec",
    "-hwaccel",
    "-hwaccel_device",
    "-hwaccel_output_format",
    "-hwaccel_flags",
    "-hwaccel_lax_profile_check",
    "-extra_hw_frames",
    "-vf",
    "-af",
    "-filter",
    "-filter_script",
    "-filter_complex",
    "-filter_complex_script",
    "-lavfi",
    "-protocol_whitelist",
    "-protocol_blacklist",
    "-format_whitelist",
    "-codec_whitelist",
    "-http_proxy",
    "-map",
    "-map_metadata",
    "-map_chapters",
    "-map_channel",
    "-metadata",
    "-disposition",
    "-discard",
    "-bsf",
    "-tag",
    "-vtag",
    "-atag",
    "-stag",
    "-program",
    "-streamid",
    "-target",
    "-apad",
    "-ss",
    "-sseof",
    "-t",
    "-to",
    "-itsoffset",
    "-itsscale",
    "-timestamp",
    "-stream_loop",
    "-seek_timestamp",
    "-output_ts_offset",
    "-analyzeduration",
    "-probesize",
    "-fflags",
    "-flags",
    "-flags2",
    "-movflags",
    "-frag_duration",
    "-min_frag_duration",
    "-max_muxing_queue_size",
    "-muxing_queue_data_threshold",
    "-max_delay",
    "-max_interleave_delta",
    "-avoid_negative_ts",
    "-copytb",
    "-copypriorss",
    "-sub_charenc",
    "-sub_charenc_mode",
    "-flush_packets",
    "-fs",
    "-auto_convert",
    "-fp_format",
    "-max_pixels",
    "-safe",
    "-reinit_filter",
    "-apply_cropping",
    "-drop_changed",
    "-threads",
    // Video / audio / encoder tuning options (Jellyfin 10.10, Silo, x264/x265/SVT-AV1/VAAPI/QSV/NVENC)
    "-b",
    "-vb",
    "-ab",
    "-minrate",
    "-maxrate",
    "-bufsize",
    "-crf",
    "-qp",
    "-q",
    "-qscale",
    "-qmin",
    "-qmax",
    "-qcomp",
    "-qdiff",
    "-qblur",
    "-global_quality",
    "-compression_level",
    "-preset",
    "-tune",
    "-profile",
    "-level",
    "-tier",
    "-pix_fmt",
    "-r",
    "-s",
    "-aspect",
    "-ac",
    "-ar",
    "-aq",
    "-sample_fmt",
    "-channel_layout",
    "-ch_layout",
    "-vol",
    "-vframes",
    "-aframes",
    "-dframes",
    "-frames",
    "-fps_mode",
    "-vsync",
    "-async",
    "-skip_frame",
    "-skip_idct",
    "-skip_loop_filter",
    "-err_detect",
    "-ec",
    "-strict",
    "-aac_coder",
    "-g",
    "-keyint_min",
    "-sc_threshold",
    "-bf",
    "-b_strategy",
    "-b_depth",
    "-b_ref_mode",
    "-refs",
    "-rc",
    "-rc_mode",
    "-rc-lookahead",
    "-look_ahead",
    "-look_ahead_depth",
    "-async_depth",
    "-low_power",
    "-extbrc",
    "-mbbrc",
    "-adaptive_i",
    "-adaptive_b",
    "-force_key_frames",
    "-forced_idr",
    "-forced-idr",
    "-idr_interval",
    "-strict_gop",
    "-sei",
    "-a53cc",
    "-spatial-aq",
    "-spatial_aq",
    "-temporal-aq",
    "-temporal_aq",
    "-multipass",
    "-no-scenecut",
    "-cq",
    "-aq-strength",
    "-weighted_pred",
    "-coder",
    "-trellis",
    "-me_method",
    "-subq",
    "-me_range",
    "-x264opts",
    "-x264-params",
    "-x265-params",
    "-x265-stats",
    "-svtav1-params",
    "-aom-params",
    "-rav1e-params",
    "-cpu-used",
    "-deadline",
    "-row-mt",
    "-tile-columns",
    "-tile-rows",
    "-color_primaries",
    "-color_trc",
    "-colorspace",
    "-color_range",
    "-chroma_sample_location",
    "-field_order",
    "-master_display",
    "-max_cll",
    // HLS / DASH / segment / file-writing muxer & attachment options
    "-hls_time",
    "-hls_list_size",
    "-hls_playlist_type",
    "-hls_flags",
    "-hls_segment_type",
    "-hls_segment_filename",
    "-hls_segment_options",
    "-hls_fmp4_init_filename",
    "-hls_fmp4_init_resend",
    "-hls_init_time",
    "-hls_allow_cache",
    "-hls_start_number_source",
    "-hls_base_url",
    "-hls_key_info_file",
    "-hls_enc",
    "-hls_enc_key",
    "-hls_enc_key_url",
    "-hls_enc_key_file",
    "-hls_enc_iv",
    "-hls_subtitle_path",
    "-hls_playlist",
    "-hls_master_name",
    "-master_pl_name",
    "-master_pl_publish_rate",
    "-var_stream_map",
    "-cc_stream_map",
    "-init_seg_name",
    "-media_seg_name",
    "-single_file",
    "-single_file_name",
    "-seg_duration",
    "-window_size",
    "-extra_window_size",
    "-use_template",
    "-use_timeline",
    "-adaptation_sets",
    "-start_number",
    "-segment_time",
    "-segment_list",
    "-segment_list_type",
    "-segment_list_flags",
    "-segment_list_size",
    "-segment_format",
    "-segment_format_options",
    "-segment_times",
    "-segment_wrap",
    "-segment_start_number",
    "-segment_header_filename",
    "-reset_timestamps",
    "-break_non_keyframes",
    "-header",
    "-pass",
    "-passlogfile",
    "-attach",
    "-dump_attachment",
    "-fpre",
    "-vpre",
    "-apre",
    "-spre",
    "-stats_enc_pre",
    "-stats_enc_post",
    "-stats_mux_pre",
    "-stats_enc_pre_fmt",
    "-stats_enc_post_fmt",
    "-stats_mux_pre_fmt",
    // Protocol / demuxer / misc options
    "-headers",
    "-user_agent",
    "-cookies",
    "-timeout",
    "-rw_timeout",
    "-reconnect",
    "-reconnect_streamed",
    "-reconnect_at_eof",
    "-reconnect_on_network_error",
    "-reconnect_on_http_error",
    "-reconnect_delay_max",
    "-reconnect_max_retries",
    "-multiple_requests",
    "-seekable",
    "-tls_verify",
    "-ca_file",
    "-cert_file",
    "-key_file",
    "-canvas_size",
    "-rtsp_transport",
    "-rtsp_flags",
    "-stimeout",
    "-fifo_size",
    "-fifo_format",
    "-format_opts",
    "-graph",
    "-graph_file",
    "-overrun_nonfatal",
    "-buffer_size",
    "-pkt_size",
    "-payload_type",
    "-cryptokey",
    "-decryption_key",
    "-encryption_key",
    "-encryption_scheme",
    "-encryption_kid",
    "-start_time_realtime",
    "-muxdelay",
    "-muxpreload",
    "-mpegts_copyts",
    "-mpegts_start_pid",
    "-mpegts_service_id",
    "-mpegts_flags",
    "-write_xing",
    "-id3v2_version",
    "-write_id3v1",
    "-reserve_index_space",
    "-brand",
    "-use_editlist",
    "-ignore_editlist",
    "-export_xmp",
    "-export_all",
    "-default_mode",
    "-cues_to_front",
    "-cluster_size_limit",
    "-cluster_time_limit",
    "-live",
    "-dash",
    "-update",
    "-start_number_range",
    "-pattern_type",
    "-framerate",
    "-video_size",
    "-input_format",
    "-pixel_format",
    "-sws_flags",
    "-sws_dither",
];

/// Returns `true` when `flag` is in the curated set of known value-taking FFmpeg options
/// (including `-/opt` file-backed options and any `:stream_specifier` form).
fn is_known_value_taking_option(flag: &str) -> bool {
    if !flag.starts_with('-') || flag == "-" || flag.starts_with("--") {
        return false;
    }
    let base = base_option_name(flag);
    if base.contains('=') {
        return false;
    }
    is_file_backed_option_flag(flag) || KNOWN_VALUE_TAKING_OPTIONS.contains(&base)
}

/// Returns `true` when `flag` is a known value-less `ffmpeg` CLI option (standalone probe/help
/// option, value-less `OPT_TYPE_FUNC`, or `OPT_TYPE_BOOL` with optional `-no` negation and
/// optional `:stream_specifier` suffix).
fn is_valueless_ffmpeg_option(flag: &str) -> bool {
    let base_with_dash = base_option_name(flag);
    if STANDALONE_PROBE_FLAGS.contains(&flag) || STANDALONE_PROBE_FLAGS.contains(&base_with_dash) {
        return true;
    }
    let Some(base) = base_with_dash.strip_prefix('-') else {
        return false;
    };
    if base.is_empty() || base.starts_with('-') || base.starts_with('/') || base.contains('=') {
        return false;
    }
    if FFTOOLS_VALUELESS_FUNC_OPTIONS.contains(&base) || FFTOOLS_BOOL_OPTIONS.contains(&base) {
        return true;
    }
    if let Some(negated) = base.strip_prefix("no") {
        if FFTOOLS_BOOL_OPTIONS.contains(&negated) {
            return true;
        }
    }
    false
}

/// Returns `true` when `flag` is an `ffmpeg` CLI option that consumes the following argv token as its value.
///
/// Mirrors FFmpeg's `fftools/cmdutils.c` (`parse_option` / `find_option`): strips any
/// `:stream_specifier` suffix and treats every single-dash `-<option>` (including all codec,
/// muxer, demuxer, protocol, and filter `AVOption`s and `-/opt` file-backed options) as
/// value-taking UNLESS it belongs to the finite value-less `fftools` option set. Double-dash
/// flags (`--...`) and inline `=` assignments (`-opt=val` / `--opt=val`, where `=` appears before
/// any `:stream_specifier`) do not consume the following token.
fn option_takes_value(flag: &str) -> bool {
    if !flag.starts_with('-') || flag == "-" || flag.starts_with("--") {
        return false;
    }
    let base = base_option_name(flag);
    if base.contains('=') {
        return false;
    }
    !is_valueless_ffmpeg_option(flag)
}

/// Fail-closed guard: in the output section of an `ffmpeg` command line, an *unknown*
/// (non-allowlisted) flag must never swallow the final positional output token (even when
/// followed only by trailing value-less options such as `-y`).
///
/// Known value-taking options (such as `-loglevel`, `-v`, `-stats_period`, `-c:v`, `-f`, etc.)
/// always consume their value so valid trailing global options like `out.mp4 -loglevel error`
/// parse with `out.mp4` as the only output and without corrupting argv in
/// [`apply_ffmpeg_thread_cap`].
fn would_swallow_final_output<S: AsRef<str>>(
    args: &[S],
    idx: usize,
    is_output_section: bool,
) -> bool {
    if !is_output_section {
        return false;
    }
    let flag = args[idx].as_ref();
    if is_known_value_taking_option(flag) {
        return false;
    }
    let Some(next) = args.get(idx + 1).map(AsRef::as_ref) else {
        return false;
    };
    if next.starts_with('-') && next != "-" {
        return false;
    }
    args[idx + 2..]
        .iter()
        .all(|tok| is_valueless_ffmpeg_option(tok.as_ref()))
}

fn is_video_codec_flag(flag: &str) -> bool {
    let base = base_option_name(flag);
    if base == "-vcodec" {
        return true;
    }
    matches!(base, "-c" | "-codec") && option_stream_specifier(flag).is_some_and(spec_targets_video)
}

fn is_video_filter_flag(flag: &str) -> bool {
    let base = base_option_name(flag);
    matches!(base, "-vf" | "-filter_complex" | "-lavfi")
        || (base == "-filter" && option_stream_specifier(flag).is_some_and(spec_targets_video))
}

fn is_hwaccel_flag(flag: &str) -> bool {
    base_option_name(flag) == "-hwaccel"
}

fn is_hwaccel_output_format_flag(flag: &str) -> bool {
    base_option_name(flag) == "-hwaccel_output_format"
}

fn is_hwaccel_device_flag(flag: &str) -> bool {
    base_option_name(flag) == "-hwaccel_device"
}

fn is_pipe_or_stdio_target(spec: &str) -> bool {
    let lower = spec.trim().to_ascii_lowercase();
    lower == "-" || lower == "pipe:" || lower.starts_with("pipe:") || lower.starts_with("fd:")
}

fn is_stdout_pipe_target(spec: &str) -> bool {
    let lower = spec.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "-" | "pipe:" | "pipe:1" | "pipe:stdout" | "fd:1"
    )
}

fn is_stdin_pipe_target(spec: &str) -> bool {
    let lower = spec.trim().to_ascii_lowercase();
    lower == "-" || lower == "pipe:" || lower == "pipe:0"
}

fn is_null_discard_target(spec: &str) -> bool {
    let trimmed = spec.trim();
    trimmed == "-" || trimmed == "/dev/null" || trimmed.eq_ignore_ascii_case("null")
}

fn is_zero_duration_value(val: &str) -> bool {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Ok(secs) = trimmed.parse::<f64>() {
        return secs == 0.0;
    }
    matches!(
        trimmed,
        "00:00:00" | "00:00:00.0" | "00:00:00.00" | "00:00:00.000"
    )
}

fn is_zero_or_one_frame_count(val: &str) -> bool {
    matches!(val.trim(), "0" | "1")
}

fn is_frame_limit_flag(flag: &str) -> bool {
    matches!(
        base_option_name(flag),
        "-frames" | "-vframes" | "-aframes" | "-dframes"
    )
}

fn is_any_codec_flag(flag: &str) -> bool {
    matches!(
        base_option_name(flag),
        "-c" | "-codec" | "-vcodec" | "-acodec" | "-scodec"
    )
}

fn is_file_output_option_flag(flag: &str) -> bool {
    matches!(
        base_option_name(flag),
        "-hls_segment_filename"
            | "-hls_fmp4_init_filename"
            | "-hls_subtitle_path"
            | "-master_pl_name"
            | "-hls_master_name"
            | "-init_seg_name"
            | "-media_seg_name"
            | "-single_file_name"
            | "-segment_list"
            | "-segment_header_filename"
            | "-header"
            | "-x265-stats"
            | "-sdp_file"
            | "-progress"
            | "-passlogfile"
            | "-vstats_file"
            | "-print_graphs_file"
            | "-dump_attachment"
            | "-stats_enc_pre"
            | "-stats_enc_post"
            | "-stats_mux_pre"
    )
}

fn is_output_dir_relative_option_flag(flag: &str) -> bool {
    matches!(
        base_option_name(flag),
        "-hls_fmp4_init_filename"
            | "-master_pl_name"
            | "-hls_master_name"
            | "-init_seg_name"
            | "-media_seg_name"
            | "-single_file_name"
    )
}

fn is_file_input_option_flag(flag: &str) -> bool {
    is_file_backed_option_flag(flag)
        || matches!(
            base_option_name(flag),
            "-filter_complex_script"
                | "-filter_script"
                | "-attach"
                | "-fpre"
                | "-vpre"
                | "-apre"
                | "-spre"
                | "-hls_key_info_file"
                | "-hls_enc_key_file"
                | "-graph_file"
        )
}

fn strip_file_scheme(raw: &str) -> &str {
    if raw
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("file://"))
    {
        let rest = &raw[7..];
        if rest.starts_with('/') {
            return rest;
        }
        if rest
            .get(..10)
            .is_some_and(|p| p.eq_ignore_ascii_case("localhost/"))
        {
            return &rest[9..];
        }
        return raw;
    }
    if raw
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("file:"))
    {
        let rest = &raw[5..];
        if !rest.is_empty() && !rest.starts_with("//") {
            return rest;
        }
    }
    raw
}

fn is_unparseable_or_scheme_output(out: &str) -> bool {
    if out.is_empty() || out.contains('\0') || out.starts_with('[') || out.contains("://") {
        return true;
    }
    if let Some((raw_scheme, _)) = out.split_once(':') {
        let trimmed = raw_scheme.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower == "subfile" || lower.starts_with("subfile,") || is_valid_uri_scheme(trimmed) {
            return true;
        }
    }
    false
}

fn input_basename_matches_silo_tonemap_probe(input: &str) -> bool {
    let stripped = strip_file_scheme(input);
    let base = stripped.rsplit('/').next().unwrap_or(stripped);
    base.starts_with("silo-tonemap-probe-")
}

/// Returns `true` if the `ffmpeg` invocation is a probe/info/synthetic smoke-test call
/// (or has no `-i <input>`) and must therefore always run locally without hitting the
/// remote transcode dispatcher.
///
/// Catches:
/// - Standalone listing/help flags (`-version`, `-encoders`, `-filters`, `-hwaccels`, `-bsfs`,
///   `-muxers`, `-h ...`, `-init_hw_device list`, etc.) and invocations with no `-i`.
/// - Synthetic `-f lavfi -i ...` smoke probes and warmups (such as Silo's `testsrc2`/`color`/
///   `anullsrc` probes writing to `-f null -` or `pipe:1`), while preserving lavfi parity
///   transcodes that write a real output file.
/// - Silo's `tonemap/probe_smoke` fixture (`silo-tonemap-probe-*` -> `-f null -`).
/// - Zero/single-frame or zero-duration `-f null -` probes (`-frames:v 0|1`, `-frames:a 1`,
///   `-t 0` -> `-f null -`).
/// - Concat capability probes (`-f concat ... -i pipe:0 -f null -` without filters or encoders).
pub fn is_probe<S: AsRef<str>>(args: &[S]) -> bool {
    if args.is_empty() {
        return true;
    }

    let (_, last_input_idx) = find_first_and_last_input_idx(args);
    let mut has_input = false;
    let mut prev_format: Option<&str> = None;
    let mut has_lavfi_input = false;
    let mut has_concat_pipe_input = false;
    let mut has_tonemap_probe_input = false;
    let mut has_null_output = false;
    let mut has_regular_file_output = false;
    let mut has_zero_or_single_frame_limit = false;
    let mut has_any_filter = false;
    let mut has_output_encoder = false;
    let mut has_video_copy = false;
    let mut has_video_encoder = false;

    let mut i = 0usize;
    let mut after_double_dash = false;
    while i < args.len() {
        let arg = args[i].as_ref();
        if after_double_dash {
            if has_input && !is_pipe_or_stdio_target(arg) {
                if prev_format.is_some_and(|fmt| fmt.eq_ignore_ascii_case("null"))
                    && is_null_discard_target(arg)
                {
                    has_null_output = true;
                } else {
                    has_regular_file_output = true;
                }
                prev_format = None;
            }
            i += 1;
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            i += 1;
            continue;
        }
        let base_arg = base_option_name(arg);
        if STANDALONE_PROBE_FLAGS.contains(&arg) || STANDALONE_PROBE_FLAGS.contains(&base_arg) {
            return true;
        }
        let next = args.get(i + 1).map(AsRef::as_ref);
        if base_arg == "-init_hw_device" {
            if let Some(val) = next {
                if val.eq_ignore_ascii_case("list") {
                    return true;
                }
                i += 2;
                continue;
            }
            return true;
        }
        if base_arg == "-f" {
            if let Some(val) = next {
                prev_format = Some(val);
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if base_arg == "-i" {
            if let Some(val) = next {
                if !val.is_empty() {
                    has_input = true;
                    if prev_format.is_some_and(|fmt| fmt.eq_ignore_ascii_case("lavfi")) {
                        has_lavfi_input = true;
                    }
                    if prev_format.is_some_and(|fmt| fmt.eq_ignore_ascii_case("concat"))
                        && is_stdin_pipe_target(val)
                    {
                        has_concat_pipe_input = true;
                    }
                    if input_basename_matches_silo_tonemap_probe(val) {
                        has_tonemap_probe_input = true;
                    }
                }
                prev_format = None;
                i += 2;
                continue;
            }
            return true;
        }
        if is_frame_limit_flag(arg) {
            if let Some(val) = next {
                if is_zero_or_one_frame_count(val) {
                    has_zero_or_single_frame_limit = true;
                }
                i += 2;
                continue;
            }
        }
        if base_arg == "-t" {
            if let Some(val) = next {
                if is_zero_duration_value(val) {
                    has_zero_or_single_frame_limit = true;
                }
                i += 2;
                continue;
            }
        }
        if is_any_filter_flag(arg) {
            has_any_filter = true;
            if next.is_some() {
                i += 2;
                continue;
            }
        }
        if is_any_codec_flag(arg) {
            if let Some(val) = next {
                let is_output_section = last_input_idx.is_none_or(|input_pos| i > input_pos + 1);
                if is_output_section {
                    let affects_video = is_video_codec_flag(arg)
                        || (matches!(base_arg, "-c" | "-codec")
                            && option_stream_specifier(arg).is_none());
                    if val.eq_ignore_ascii_case("copy") {
                        if affects_video {
                            has_video_copy = true;
                        }
                    } else {
                        has_output_encoder = true;
                        if affects_video {
                            has_video_encoder = true;
                        }
                    }
                }
                i += 2;
                continue;
            }
        }
        if is_file_output_option_flag(arg) {
            if let Some(val) = next {
                if !is_pipe_or_stdio_target(val) {
                    has_regular_file_output = true;
                }
                i += 2;
                continue;
            }
        }
        let is_output_section = last_input_idx.is_some_and(|input_pos| i > input_pos + 1);
        if option_takes_value(arg) && !would_swallow_final_output(args, i, is_output_section) {
            i += 2;
            continue;
        }

        // Positional output target (after `-i`).
        if is_output_section && (!arg.starts_with('-') || arg == "-") {
            if prev_format.is_some_and(|fmt| fmt.eq_ignore_ascii_case("null"))
                && is_null_discard_target(arg)
            {
                has_null_output = true;
            } else if !is_pipe_or_stdio_target(arg) {
                has_regular_file_output = true;
            }
            prev_format = None;
        }
        i += 1;
    }

    if !has_input {
        return true;
    }
    if has_lavfi_input && !has_regular_file_output {
        return true;
    }
    if has_null_output && (has_tonemap_probe_input || has_zero_or_single_frame_limit) {
        return true;
    }
    if has_null_output && !has_regular_file_output && has_video_copy && !has_video_encoder {
        return true;
    }
    if has_null_output && has_concat_pipe_input && !has_any_filter && !has_output_encoder {
        return true;
    }
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputPathKind {
    Positional,
    /// Resolved by FFmpeg relative to the associated positional output's parent directory
    /// (verified against FFmpeg `libavformat/hlsenc.c` for `-hls_fmp4_init_filename` and
    /// `-master_pl_name`, and DASH `-init_seg_name` / `-media_seg_name`).
    RelativeToOutputDir,
    /// Resolved by FFmpeg relative to process `cwd` (including `-hls_segment_filename`,
    /// `-segment_list`, `-sdp_file`, `-progress`, `-passlogfile*`, `-vstats_file`,
    /// `-dump_attachment*`, and `-f tee` slave targets/options).
    CwdRelativeOption,
    /// Implicit log file written into `cwd` by a boolean flag (`-report`, `-vstats`).
    ImplicitCwdLog,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ClassifiedOutput {
    path: String,
    kind: OutputPathKind,
    associated_output: Option<String>,
}

/// Splits an FFmpeg `-f tee` output spec into individual slave specs on unquoted, unescaped `|`.
fn split_tee_slaves(raw: &str) -> Vec<&str> {
    let mut slaves = Vec::new();
    let bytes = raw.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_single = false;
    let mut escaped = false;

    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        match b {
            b'\\' if !in_single => escaped = true,
            b'\'' => in_single = !in_single,
            b'|' if !in_single => {
                slaves.push(&raw[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start <= raw.len() {
        slaves.push(&raw[start..]);
    }
    slaves
}

/// Finds the closing `]` of a leading `[...]` option block in an FFmpeg `-f tee` slave,
/// respecting `\` escapes and `'...'` quoting.
fn find_tee_option_block_end(slave: &str) -> Option<usize> {
    let bytes = slave.as_bytes();
    if bytes.first() != Some(&b'[') {
        return None;
    }
    let mut i = 1usize;
    let mut in_single = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        match b {
            b'\\' if !in_single => escaped = true,
            b'\'' => in_single = !in_single,
            b']' if !in_single => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

fn is_tee_option_file_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "hls_segment_filename"
            | "hls_fmp4_init_filename"
            | "hls_subtitle_path"
            | "master_pl_name"
            | "hls_master_name"
            | "init_seg_name"
            | "media_seg_name"
            | "single_file_name"
            | "segment_list"
            | "segment_header_filename"
            | "header"
            | "x265-stats"
            | "sdp_file"
            | "progress"
            | "print_graphs_file"
            | "dump_attachment"
            | "stats_enc_pre"
            | "stats_enc_post"
            | "stats_mux_pre"
            | "filename"
            | "file"
            | "passlogfile"
            | "vstats_file"
    )
}

/// Extracts output targets (and any file-writing slave options inside `[...]`) from an FFmpeg
/// `-f tee` specification. Malformed or unclosed `[...]` specs are returned verbatim so callers
/// fail closed.
fn extract_tee_slave_targets(raw: &str) -> Vec<String> {
    let mut targets = Vec::new();
    for slave in split_tee_slaves(raw) {
        let trimmed = slave.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') {
            let Some(close_idx) = find_tee_option_block_end(trimmed) else {
                push_unique(&mut targets, trimmed.to_string());
                continue;
            };
            let opts = &trimmed[1..close_idx];
            for part in split_filter_args(opts) {
                if let Some((k, v)) = part.trim().split_once('=') {
                    if is_tee_option_file_key(k.trim()) {
                        let val = unescape_filter_value(v);
                        if !val.is_empty() && !is_pipe_or_stdio_target(&val) {
                            let path = strip_file_scheme(&val).to_string();
                            if !path.is_empty() {
                                push_unique(&mut targets, path);
                            }
                        }
                    }
                }
            }
            let target = trimmed[close_idx + 1..].trim();
            if target.is_empty() {
                push_unique(&mut targets, trimmed.to_string());
            } else if !is_pipe_or_stdio_target(target) {
                let path = strip_file_scheme(target).to_string();
                if !path.is_empty() {
                    push_unique(&mut targets, path);
                }
            }
        } else if !is_pipe_or_stdio_target(trimmed) {
            let path = strip_file_scheme(trimmed).to_string();
            if !path.is_empty() {
                push_unique(&mut targets, path);
            }
        }
    }
    targets
}

fn extract_format_opts_output_paths(raw: &str, out: &mut Vec<String>) {
    let mut scan = |s: &str| {
        for part in split_filter_args(s) {
            if let Some((k, v)) = part.trim().split_once('=') {
                if is_tee_option_file_key(k.trim()) {
                    let val = unescape_filter_value(v);
                    if !val.is_empty() && !is_pipe_or_stdio_target(&val) {
                        let path = strip_file_scheme(&val).to_string();
                        if !path.is_empty() {
                            push_unique(out, path);
                        }
                    }
                }
            }
        }
    };
    scan(raw);
    if raw.contains("\\\\") {
        let unescaped = unescape_one_filter_level(raw);
        scan(&unescaped);
    }
}

fn is_readonly_file_filter(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "movie"
            | "amovie"
            | "subtitles"
            | "ass"
            | "lut3d"
            | "haldclut"
            | "sendcmd"
            | "asendcmd"
            | "drawtext"
            | "curves"
            | "libplacebo"
            | "sofalizer"
            | "headphone"
            | "openclsrc"
            | "program_opencl"
            | "removelogo"
            | "afir"
            | "dnn_processing"
    )
}

fn extract_filter_node_output_paths(name_lower: &str, args: &str, out: &mut Vec<String>) {
    if is_readonly_file_filter(name_lower) {
        return;
    }
    let short_f_is_output = matches!(name_lower, "psnr" | "ssim" | "apsnr" | "ssim360");
    let result_is_output = name_lower == "vidstabdetect";
    for part in split_filter_args(args) {
        let Some((k, v)) = part.trim().split_once('=') else {
            continue;
        };
        let key_lower = k.trim().to_ascii_lowercase();
        let is_output_key = matches!(
            key_lower.as_str(),
            "file" | "stats_file" | "filename" | "log_path"
        ) || (short_f_is_output && key_lower == "f")
            || (result_is_output && key_lower == "result");
        if !is_output_key {
            continue;
        }
        let val = unescape_filter_value(v);
        if !val.is_empty() && !is_pipe_or_stdio_target(&val) {
            let path = strip_file_scheme(&val).to_string();
            if !path.is_empty() {
                push_unique(out, path);
            }
        }
    }
}

fn extract_filtergraph_output_paths(graph: &str, out: &mut Vec<String>) {
    for raw_node in split_filtergraph_nodes(graph) {
        let Some((name, Some(args))) = parse_filter_node(raw_node) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        extract_filter_node_output_paths(&lower, args, out);
        if args.contains("\\\\") {
            let unescaped = unescape_one_filter_level(args);
            extract_filter_node_output_paths(&lower, &unescaped, out);
        }
    }
}

fn is_codec_params_flag(flag: &str) -> bool {
    matches!(
        base_option_name(flag),
        "-x265-params" | "-x264-params" | "-x264opts" | "-svtav1-params"
    )
}

fn extract_codec_params_output_paths(params: &str, out: &mut Vec<String>) {
    let mut scan = |s: &str| {
        for part in split_filter_args(s) {
            let Some((k, v)) = part.trim().split_once('=') else {
                continue;
            };
            let key_lower = k.trim().to_ascii_lowercase();
            if matches!(
                key_lower.as_str(),
                "stats" | "csv" | "analysis-save" | "analysis-load" | "stat-file"
            ) {
                let val = unescape_filter_value(v);
                if !val.is_empty() && !is_pipe_or_stdio_target(&val) {
                    let path = strip_file_scheme(&val).to_string();
                    if !path.is_empty() {
                        push_unique(out, path);
                    }
                }
            }
        }
    };
    scan(params);
    if params.contains("\\\\") {
        let unescaped = unescape_one_filter_level(params);
        scan(&unescaped);
    }
}

fn extract_output_paths_classified<S: AsRef<str>>(args: &[S]) -> Vec<ClassifiedOutput> {
    let (_, last_input_idx) = find_first_and_last_input_idx(args);
    let mut outputs: Vec<ClassifiedOutput> = Vec::new();
    let mut pending_rel_to_output_dir: Vec<usize> = Vec::new();
    let mut prev_format: Option<&str> = None;
    let mut prev_fifo_format: Option<&str> = None;
    let mut i = 0usize;
    let mut after_double_dash = false;

    let push_classified =
        |out: &mut Vec<ClassifiedOutput>, path: String, kind: OutputPathKind| -> Option<usize> {
            if path.is_empty() {
                return None;
            }
            if let Some(pos) = out
                .iter()
                .position(|e| e.path == path && e.kind == kind && e.associated_output.is_none())
            {
                return Some(pos);
            }
            out.push(ClassifiedOutput {
                path,
                kind,
                associated_output: None,
            });
            Some(out.len() - 1)
        };

    let handle_positional = |outputs: &mut Vec<ClassifiedOutput>,
                             pending: &mut Vec<usize>,
                             arg: &str,
                             fmt: Option<&str>,
                             fifo_fmt: Option<&str>| {
        let is_null =
            fmt.is_some_and(|f| f.eq_ignore_ascii_case("null")) && is_null_discard_target(arg);
        if is_null {
            return;
        }
        let is_tee = fmt.is_some_and(|f| f.eq_ignore_ascii_case("tee"))
            || (fmt.is_some_and(|f| f.eq_ignore_ascii_case("fifo"))
                && fifo_fmt.is_some_and(|f| f.eq_ignore_ascii_case("tee")));
        if is_tee {
            for target in extract_tee_slave_targets(arg) {
                push_classified(outputs, target, OutputPathKind::CwdRelativeOption);
            }
            return;
        }
        if !is_pipe_or_stdio_target(arg) {
            let path = strip_file_scheme(arg).to_string();
            if !path.is_empty() {
                for idx in pending.drain(..) {
                    if let Some(entry) = outputs.get_mut(idx) {
                        entry.associated_output = Some(path.clone());
                    }
                }
                push_classified(outputs, path, OutputPathKind::Positional);
            }
        }
    };

    while i < args.len() {
        let arg = args[i].as_ref();
        if after_double_dash {
            handle_positional(
                &mut outputs,
                &mut pending_rel_to_output_dir,
                arg,
                prev_format,
                prev_fifo_format,
            );
            prev_format = None;
            prev_fifo_format = None;
            i += 1;
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            i += 1;
            continue;
        }
        let next = args.get(i + 1).map(AsRef::as_ref);
        let base_arg = base_option_name(arg);
        if base_arg == "-f" {
            if let Some(val) = next {
                prev_format = Some(val);
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if base_arg == "-fifo_format" {
            if let Some(val) = next {
                prev_fifo_format = Some(val);
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if base_arg == "-format_opts" {
            if let Some(val) = next {
                let mut opts_paths = Vec::new();
                extract_format_opts_output_paths(val, &mut opts_paths);
                for path in opts_paths {
                    push_classified(&mut outputs, path, OutputPathKind::CwdRelativeOption);
                }
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if base_arg == "-i" {
            prev_format = None;
            prev_fifo_format = None;
            if next.is_some() {
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if base_arg == "-report" {
            push_classified(
                &mut outputs,
                "ffmpeg-report.log".to_string(),
                OutputPathKind::ImplicitCwdLog,
            );
            i += 1;
            continue;
        }
        if base_arg == "-vstats" {
            push_classified(
                &mut outputs,
                "vstats.log".to_string(),
                OutputPathKind::ImplicitCwdLog,
            );
            i += 1;
            continue;
        }
        if is_any_filter_flag(arg) || base_arg == "-graph" {
            if let Some(val) = next {
                let mut filter_outs = Vec::new();
                extract_filtergraph_output_paths(val, &mut filter_outs);
                for path in filter_outs {
                    push_classified(&mut outputs, path, OutputPathKind::CwdRelativeOption);
                }
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if is_codec_params_flag(arg) {
            if let Some(val) = next {
                let mut param_outs = Vec::new();
                extract_codec_params_output_paths(val, &mut param_outs);
                for path in param_outs {
                    push_classified(&mut outputs, path, OutputPathKind::CwdRelativeOption);
                }
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if is_file_output_option_flag(arg) {
            if let Some(val) = next {
                if !is_pipe_or_stdio_target(val) {
                    let path = strip_file_scheme(val).to_string();
                    if !path.is_empty() {
                        if is_output_dir_relative_option_flag(arg) {
                            if let Some(idx) = push_classified(
                                &mut outputs,
                                path,
                                OutputPathKind::RelativeToOutputDir,
                            ) {
                                pending_rel_to_output_dir.push(idx);
                            }
                        } else {
                            push_classified(&mut outputs, path, OutputPathKind::CwdRelativeOption);
                        }
                    }
                }
                i += 2;
                continue;
            }
        }
        let is_output_section = last_input_idx.is_some_and(|pos| i > pos + 1);
        if option_takes_value(arg) && !would_swallow_final_output(args, i, is_output_section) {
            i += 2;
            continue;
        }

        if is_output_section && (!arg.starts_with('-') || arg == "-") {
            handle_positional(
                &mut outputs,
                &mut pending_rel_to_output_dir,
                arg,
                prev_format,
                prev_fifo_format,
            );
            prev_format = None;
            prev_fifo_format = None;
        }
        i += 1;
    }

    outputs
}

/// Extracts filesystem output paths written by an `ffmpeg` invocation (positional outputs after
/// the last `-i` excluding `-`, `pipe:*`, `fd:*`, and `-f null` discard targets, `-f tee` slave
/// targets, implicit cwd log flags `-report`/`-vstats`, plus file-writing flags
/// `-hls_segment_filename`, `-hls_fmp4_init_filename`, `-master_pl_name`, `-init_seg_name`,
/// `-media_seg_name`, `-segment_list`, `-sdp_file`, `-progress`, `-passlogfile*`, `-vstats_file`,
/// and `-dump_attachment*`).
///
/// Optional local `file:` / `file:///` / `file://localhost/` prefixes are stripped so callers
/// receive raw filesystem paths.
pub fn extract_output_paths<S: AsRef<str>>(args: &[S]) -> Vec<String> {
    let mut outputs = Vec::new();
    for entry in extract_output_paths_classified(args) {
        push_unique(&mut outputs, entry.path);
    }
    outputs
}

/// Returns `true` when `path` equals `root` or lies strictly underneath `root` on a
/// path-component boundary (rejecting relative paths, NUL bytes, and `..` segments).
pub fn path_within_root_component_boundary(path: &str, root: &str) -> bool {
    if !path.starts_with('/')
        || !root.starts_with('/')
        || path.contains('\0')
        || root.contains('\0')
    {
        return false;
    }
    if path.split('/').any(|seg| seg == "..") || root.split('/').any(|seg| seg == "..") {
        return false;
    }
    let mut path_segs = path.split('/').filter(|seg| !seg.is_empty() && *seg != ".");
    let mut root_segs = root.split('/').filter(|seg| !seg.is_empty() && *seg != ".");
    loop {
        match (root_segs.next(), path_segs.next()) {
            (None, _) => return true,
            (Some(r), Some(p)) if r == p => continue,
            _ => return false,
        }
    }
}

fn parent_dir_of_absolute_path(path: &str) -> Option<String> {
    let parent = path.rsplit_once('/')?.0;
    Some(if parent.is_empty() {
        "/".to_string()
    } else {
        parent.to_string()
    })
}

fn resolve_classified_output(entry: &ClassifiedOutput, cwd: &str) -> Result<String, String> {
    let out = &entry.path;
    if out.starts_with('/') {
        return Ok(out.clone());
    }
    if is_unparseable_or_scheme_output(out) {
        return Err(out.clone());
    }
    if entry.kind == OutputPathKind::RelativeToOutputDir {
        if let Some(ref assoc) = entry.associated_output {
            let resolved_assoc = if assoc.starts_with('/') {
                assoc.clone()
            } else if !is_unparseable_or_scheme_output(assoc) && cwd.starts_with('/') {
                format!("{}/{assoc}", cwd.trim_end_matches('/'))
            } else {
                return Err(out.clone());
            };
            let Some(parent) = parent_dir_of_absolute_path(&resolved_assoc) else {
                return Err(out.clone());
            };
            return Ok(format!("{}/{out}", parent.trim_end_matches('/')));
        }
    }
    if cwd.starts_with('/') {
        Ok(format!("{}/{out}", cwd.trim_end_matches('/')))
    } else {
        Err(out.clone())
    }
}

/// Checks every filesystem output path extracted from `args` against `allowed_roots` on a
/// path-component boundary.
///
/// Relative paths are resolved against `cwd`, except muxer sibling filenames such as
/// `-hls_fmp4_init_filename` (which FFmpeg's `hlsenc` resolves relative to the associated HLS
/// playlist output directory). Unknown schemes, wrapper protocols (`cache:`, `async:`, `crypto:`,
/// `subfile:`, `concat:`, etc.), and malformed `-f tee` specs fail closed and are returned as
/// outside `allowed_roots`.
///
/// Returns `Some(path)` for the first output path that falls outside all `allowed_roots`
/// (e.g. Silo's `PrepareFile` writing `/var/lib/silo/downloads/<id>.part`), or `None` when
/// every output path is inside `allowed_roots` (or the invocation writes no files).
pub fn first_output_path_outside_roots<S: AsRef<str>>(
    args: &[S],
    cwd: &str,
    allowed_roots: &[&str],
) -> Option<String> {
    let outputs = extract_output_paths_classified(args);
    for entry in &outputs {
        let resolved = match resolve_classified_output(entry, cwd) {
            Ok(p) => p,
            Err(raw) => return Some(raw),
        };
        let allowed = allowed_roots
            .iter()
            .any(|root| path_within_root_component_boundary(&resolved, root));
        if !allowed {
            return Some(resolved);
        }
    }
    None
}

/// Returns the first output path in `args` whose effective filesystem destination depends on
/// process `cwd` (or is unparseable / uses an unstripped scheme or `..` traversal).
///
/// Used by `af-transcode worker` when a requested `cwd` is clamped to the worker's runtime
/// fallback directory (`/run/aetherflow-transcode-worker`) so relative outputs can never land
/// inside the worker socket directory while preserving Jellyfin's relative
/// `-hls_fmp4_init_filename` paired with an absolute HLS playlist output path.
pub fn first_cwd_relative_output_path<S: AsRef<str>>(args: &[S]) -> Option<String> {
    let outputs = extract_output_paths_classified(args);
    for entry in outputs {
        let out = entry.path;
        if out.starts_with('/') {
            if out.contains('\0') || out.split('/').any(|seg| seg == "..") {
                return Some(out);
            }
            continue;
        }
        if entry.kind == OutputPathKind::RelativeToOutputDir {
            if is_unparseable_or_scheme_output(&out) || out.split('/').any(|seg| seg == "..") {
                return Some(out);
            }
            let anchored_to_abs_output = entry.associated_output.as_deref().is_some_and(|assoc| {
                assoc.starts_with('/')
                    && !assoc.contains('\0')
                    && !assoc.split('/').any(|seg| seg == "..")
            });
            if anchored_to_abs_output {
                continue;
            }
        }
        return Some(out);
    }
    None
}

fn normalize_lexical_absolute_path(path: &str) -> String {
    let mut stack: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    if stack.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", stack.join("/"))
    }
}

fn unwrap_filesystem_specs(raw: &str, depth: usize, out: &mut Vec<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() || is_pipe_or_stdio_target(trimmed) {
        return;
    }
    if depth >= MAX_PROTOCOL_WRAPPER_DEPTH {
        push_unique(out, trimmed.to_string());
        return;
    }
    let stripped = strip_file_scheme(trimmed);
    if stripped != trimmed {
        unwrap_filesystem_specs(stripped, depth + 1, out);
        return;
    }
    if trimmed.starts_with('/') || trimmed.starts_with("./") || trimmed.starts_with("../") {
        push_unique(out, trimmed.to_string());
        return;
    }
    if let Some((raw_proto, rest)) = trimmed.split_once(':') {
        let proto_lower = raw_proto.trim().to_ascii_lowercase();
        if proto_lower == "data" {
            return;
        }
        if proto_lower == "subfile" || proto_lower.starts_with("subfile,") {
            unwrap_filesystem_specs(rest, depth + 1, out);
            return;
        }
        if is_valid_uri_scheme(raw_proto.trim()) {
            if rest.starts_with("//") {
                if proto_lower.contains('+') {
                    let parts: Vec<&str> = proto_lower.split('+').collect();
                    if parts.last() == Some(&"file") {
                        let inner_file = format!("file:{rest}");
                        let inner_stripped = strip_file_scheme(&inner_file);
                        if inner_stripped != inner_file {
                            unwrap_filesystem_specs(inner_stripped, depth + 1, out);
                            return;
                        }
                    }
                }
                push_unique(out, trimmed.to_string());
                return;
            }
            if proto_lower == "concat" {
                for segment in rest.split('|') {
                    unwrap_filesystem_specs(segment, depth + 1, out);
                }
                return;
            }
            if proto_lower == "tee" {
                for target in extract_tee_slave_targets(rest) {
                    unwrap_filesystem_specs(&target, depth + 1, out);
                }
                return;
            }
            if WRAPPER_PROTOCOLS.contains(&proto_lower.as_str()) {
                unwrap_filesystem_specs(rest, depth + 1, out);
                return;
            }
            if proto_lower.contains('+') {
                let parts: Vec<&str> = proto_lower.split('+').collect();
                if parts.contains(&"concat") {
                    for segment in rest.split('|') {
                        unwrap_filesystem_specs(segment, depth + 1, out);
                    }
                    return;
                }
                if parts.contains(&"tee") {
                    for target in extract_tee_slave_targets(rest) {
                        unwrap_filesystem_specs(&target, depth + 1, out);
                    }
                    return;
                }
                if parts
                    .iter()
                    .any(|p| WRAPPER_PROTOCOLS.contains(p) || *p == "file")
                {
                    unwrap_filesystem_specs(rest, depth + 1, out);
                    return;
                }
            }
        }
    }
    push_unique(out, trimmed.to_string());
}

fn is_filter_file_option_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "filename"
            | "file"
            | "fontfile"
            | "textfile"
            | "fontsdir"
            | "stats_file"
            | "log_path"
            | "psfile"
            | "custom_shader_path"
            | "sofa"
            | "model"
            | "model_filename"
            | "script"
            | "source"
            | "program"
    )
}

fn is_positional_file_filter(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "movie"
            | "amovie"
            | "subtitles"
            | "ass"
            | "lut3d"
            | "sendcmd"
            | "asendcmd"
            | "openclsrc"
            | "program_opencl"
    )
}

fn extract_filter_node_referenced_specs(
    args: &str,
    positional_file: bool,
    short_f_is_file: bool,
    out: &mut Vec<String>,
) {
    for (idx, part) in split_filter_args(args).into_iter().enumerate() {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim();
            if is_filter_file_option_key(key) || (short_f_is_file && key.eq_ignore_ascii_case("f"))
            {
                let val = unescape_filter_value(v);
                if key.eq_ignore_ascii_case("model") {
                    // Handle `libvmaf` `model=path=/path/to/model.json|...`
                    for sub in val.split('|') {
                        if let Some((sk, sv)) = sub.trim().split_once('=') {
                            if sk.trim().eq_ignore_ascii_case("path") {
                                unwrap_filesystem_specs(&unescape_filter_value(sv), 0, out);
                            }
                        } else {
                            unwrap_filesystem_specs(sub, 0, out);
                        }
                    }
                } else {
                    unwrap_filesystem_specs(&val, 0, out);
                }
            } else if positional_file && idx == 0 && !is_ascii_filter_option_key(key) {
                let val = unescape_filter_value(trimmed);
                unwrap_filesystem_specs(&val, 0, out);
            }
        } else if positional_file && idx == 0 {
            let val = unescape_filter_value(trimmed);
            unwrap_filesystem_specs(&val, 0, out);
        }
    }
}

fn extract_filtergraph_referenced_specs(graph: &str, out: &mut Vec<String>) {
    for raw_node in split_filtergraph_nodes(graph) {
        let Some((name, args_opt)) = parse_filter_node(raw_node) else {
            continue;
        };
        let Some(args) = args_opt else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        let positional_file = is_positional_file_filter(&lower);
        let short_f_is_file = positional_file || matches!(lower.as_str(), "psnr" | "ssim");

        extract_filter_node_referenced_specs(args, positional_file, short_f_is_file, out);
        if args.contains("\\\\") {
            let unescaped = unescape_one_filter_level(args);
            extract_filter_node_referenced_specs(&unescaped, positional_file, short_f_is_file, out);
        }
    }
}

fn resolve_and_normalize_referenced_path(raw: &str, cwd: &str) -> String {
    if raw.starts_with('/') {
        return normalize_lexical_absolute_path(raw);
    }
    if cwd.starts_with('/') && !is_unparseable_or_scheme_output(raw) {
        let joined = format!("{}/{raw}", cwd.trim_end_matches('/'));
        return normalize_lexical_absolute_path(&joined);
    }
    raw.to_string()
}

/// Convenience wrapper around [`extract_referenced_paths`] without `cwd` resolution:
/// absolute paths (and muxer sibling filenames paired with an absolute positional output) are
/// returned lexically normalized, while cwd-relative paths are returned unwrapped as-is for
/// callers that perform their own `cwd` joining.
pub fn extract_all_referenced_paths<S: AsRef<str>>(args: &[S]) -> Vec<String> {
    extract_referenced_paths(args, "")
}

/// Extracts all filesystem paths referenced by an `ffmpeg` `args` slice (inputs, outputs,
/// file-reading/writing CLI options, and filtergraph file parameters).
///
/// Local `file:` / `file:///` / `file://localhost/` and wrapper protocol prefixes (`cache:`,
/// `async:`, `crypto:`, `subfile*:`, `concat:`, etc.) are unwrapped recursively. Relative paths
/// are resolved against `cwd` (except muxer sibling filenames such as `-hls_fmp4_init_filename`,
/// which resolve relative to their associated positional output directory) and lexically
/// normalized (collapsing `.` and `..`) so cross-app path confinement checks cannot be bypassed
/// via traversal segments such as `/var/cache/silo/../jellyfin/...`.
///
/// Pipe/stdio (`-`, `pipe:*`, `fd:*`), `data:` URIs, and `-f null` discard targets are omitted.
/// Returned paths are deduplicated while preserving discovery order.
pub fn extract_referenced_paths<S: AsRef<str>>(args: &[S], cwd: &str) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    let mut prev_format: Option<&str> = None;
    let mut i = 0usize;
    let mut after_double_dash = false;

    let push_specs = |paths: &mut Vec<String>, specs: Vec<String>| {
        for spec in specs {
            if !spec.is_empty() {
                push_unique(paths, resolve_and_normalize_referenced_path(&spec, cwd));
            }
        }
    };

    while i < args.len() {
        let arg = args[i].as_ref();
        if after_double_dash {
            i += 1;
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            i += 1;
            continue;
        }
        let next = args.get(i + 1).map(AsRef::as_ref);
        let base_arg = base_option_name(arg);
        if base_arg == "-f" {
            if let Some(val) = next {
                prev_format = Some(val);
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if base_arg == "-i" {
            if let Some(val) = next {
                let mut specs = Vec::new();
                if prev_format.is_some_and(|fmt| fmt.eq_ignore_ascii_case("lavfi")) {
                    extract_filtergraph_referenced_specs(val, &mut specs);
                } else {
                    unwrap_filesystem_specs(val, 0, &mut specs);
                }
                push_specs(&mut paths, specs);
                prev_format = None;
                i += 2;
                continue;
            }
            prev_format = None;
            i += 1;
            continue;
        }
        if is_any_filter_flag(arg) || base_arg == "-graph" {
            if let Some(val) = next {
                let mut specs = Vec::new();
                extract_filtergraph_referenced_specs(val, &mut specs);
                push_specs(&mut paths, specs);
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if is_file_input_option_flag(arg) {
            if let Some(val) = next {
                let mut specs = Vec::new();
                unwrap_filesystem_specs(val, 0, &mut specs);
                push_specs(&mut paths, specs);
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if option_takes_value(arg) {
            i += 2;
            continue;
        }
        i += 1;
    }

    for entry in extract_output_paths_classified(args) {
        let mut unwrapped = Vec::new();
        unwrap_filesystem_specs(&entry.path, 0, &mut unwrapped);
        if unwrapped.is_empty() {
            continue;
        }
        for spec in unwrapped {
            if entry.kind == OutputPathKind::RelativeToOutputDir && !spec.starts_with('/') {
                let synthetic = ClassifiedOutput {
                    path: spec,
                    kind: entry.kind,
                    associated_output: entry.associated_output.clone(),
                };
                match resolve_classified_output(&synthetic, cwd) {
                    Ok(resolved) => {
                        push_unique(&mut paths, normalize_lexical_absolute_path(&resolved));
                    }
                    Err(raw) => {
                        push_unique(&mut paths, raw);
                    }
                }
            } else {
                push_unique(
                    &mut paths,
                    resolve_and_normalize_referenced_path(&spec, cwd),
                );
            }
        }
    }

    paths
}

/// Returns `true` when `args` represents a local-only pipe or stream-copy job that should not be
/// offloaded over a remote worker WebSocket:
/// - Outputting to stdout (`pipe:1`, `pipe:`, or `-`, excluding `-f null -`) while video is
///   stream-copied (`-c copy`, `-c:v copy`, `-vcodec copy`), disabled (`-vn`), or absent (no
///   video encoder and no video filtergraph). Catches Silo's progressive HTTP remux (`remux.go`),
///   streaming subtitles (`subtitle_stream.go`/`subtitles.go`), audio-only pipes, and seek/PPS
///   copy probes while still allowing video-decoding pipe jobs such as trickplay sprite sheets
///   and chapter thumbnails.
/// - Outputting to `-f null -` with stream-copy (`-c copy` / `-c:v copy` — catches `dovi_rpu_probe`
///   and `mediasample/probe`).
pub fn is_local_only_pipe_or_copy_job<S: AsRef<str>>(args: &[S]) -> bool {
    let (_, last_input_idx) = find_first_and_last_input_idx(args);
    let Some(last_in) = last_input_idx else {
        return false;
    };

    let mut prev_format: Option<&str> = None;
    let mut writes_stdout_pipe = false;
    let mut writes_null_muxer = false;
    let mut has_video_copy = false;
    let mut has_video_encoder = false;
    let mut has_vn = false;
    let mut has_video_filter = false;

    let mut i = 0usize;
    let mut after_double_dash = false;
    while i < args.len() {
        let arg = args[i].as_ref();
        let is_output_section = i > last_in + 1;
        if after_double_dash {
            if is_output_section {
                if prev_format.is_some_and(|fmt| fmt.eq_ignore_ascii_case("null"))
                    && is_null_discard_target(arg)
                {
                    writes_null_muxer = true;
                } else if is_stdout_pipe_target(arg) {
                    writes_stdout_pipe = true;
                }
                prev_format = None;
            }
            i += 1;
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            i += 1;
            continue;
        }
        let next = args.get(i + 1).map(AsRef::as_ref);
        let base_arg = base_option_name(arg);
        if base_arg == "-f" {
            if let Some(val) = next {
                prev_format = Some(val);
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if base_arg == "-i" {
            prev_format = None;
            if next.is_some() {
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if base_arg == "-vn" && is_output_section {
            has_vn = true;
            i += 1;
            continue;
        }
        if is_video_filter_flag(arg) {
            has_video_filter = true;
            if next.is_some() {
                i += 2;
                continue;
            }
        }
        if is_output_section
            && (is_video_codec_flag(arg)
                || (matches!(base_arg, "-c" | "-codec") && option_stream_specifier(arg).is_none()))
        {
            if let Some(val) = next {
                if val.eq_ignore_ascii_case("copy") {
                    has_video_copy = true;
                } else {
                    has_video_encoder = true;
                }
                i += 2;
                continue;
            }
        }
        if base_arg == "-dump_attachment" && next.is_some() {
            if let Some(val) = next {
                if is_stdout_pipe_target(val) {
                    writes_stdout_pipe = true;
                }
            }
            i += 2;
            continue;
        }
        if option_takes_value(arg) && !would_swallow_final_output(args, i, is_output_section) {
            i += 2;
            continue;
        }

        if is_output_section && (!arg.starts_with('-') || arg == "-") {
            if prev_format.is_some_and(|fmt| fmt.eq_ignore_ascii_case("null"))
                && is_null_discard_target(arg)
            {
                writes_null_muxer = true;
            } else if is_stdout_pipe_target(arg) {
                writes_stdout_pipe = true;
            }
            prev_format = None;
        }
        i += 1;
    }

    let video_is_stream_copied = has_video_copy && !has_video_encoder;
    if writes_stdout_pipe
        && (video_is_stream_copied || has_vn || (!has_video_encoder && !has_video_filter))
    {
        return true;
    }
    if writes_null_muxer && video_is_stream_copied {
        return true;
    }
    false
}

/// Generic system deny-zone roots that offloaded `ffmpeg` invocations must never reference
/// (independent of FFmpeg option semantics).
///
/// `/home` is deliberately absent: media libraries commonly live under `/home/<user>/…`
/// (peer media binds allow it) and the worker unit runs with `ProtectHome=read-only`. Hidden
/// entries below a home directory (`/home/<user>/.ssh`, `.config`, …) are denied separately by
/// [`HOME_DOT_PATH_DENY_LABEL`].
pub const SYSTEM_DENY_ZONE_ROOTS: &[&str] = &[
    "/run/aetherflow-transcode-worker",
    "/var/cache/aetherflow-transcode-worker",
    "/etc",
    "/root",
    "/proc",
    "/sys",
    "/boot",
    "/var/lib",
    "/run",
];

/// Read-only system subtrees carved out of [`SYSTEM_DENY_ZONE_ROOTS`] so standard system
/// fontconfig paths forwarded via `FONTCONFIG_FILE` / `FONTCONFIG_PATH` remain usable while
/// all other paths under `/etc` remain denied.
pub const SYSTEM_DENY_ZONE_ALLOW_EXCEPTIONS: &[&str] = &["/etc/fonts"];

/// Returns a registered transcode app's own state directory under `/var/lib` that may
/// legitimately be referenced by that app's own jobs (for example Jellyfin reading
/// `/var/lib/jellyfin/data/subtitles/...` or running with `cwd = /var/lib/jellyfin`, or Silo
/// running with `cwd = /var/lib/silo`).
pub const fn app_state_dir(app: af_models::transcode_apps::TranscodeAppId) -> &'static str {
    match app {
        af_models::transcode_apps::TranscodeAppId::Jellyfin => "/var/lib/jellyfin",
        af_models::transcode_apps::TranscodeAppId::Silo => "/var/lib/silo",
    }
}

/// Returns `(deny_roots, allow_exceptions)` for an attributed registered app:
/// - `deny_roots` contains [`SYSTEM_DENY_ZONE_ROOTS`] plus every other registered app's
///   `cache_root` and `/var/lib/<other_app>` state directory.
/// - `allow_exceptions` contains [`SYSTEM_DENY_ZONE_ALLOW_EXCEPTIONS`] plus `source_app`'s own
///   `/var/lib/<source_app>` state directory.
pub fn deny_zones_for_app(
    source_app: af_models::transcode_apps::TranscodeAppId,
) -> (Vec<&'static str>, Vec<&'static str>) {
    let mut deny: Vec<&'static str> = SYSTEM_DENY_ZONE_ROOTS.to_vec();
    for other in af_models::transcode_apps::TranscodeAppId::ALL {
        if other == source_app {
            continue;
        }
        let cache_root = other.descriptor().cache_root;
        if !deny.contains(&cache_root) {
            deny.push(cache_root);
        }
        let state_dir = app_state_dir(other);
        if !deny.contains(&state_dir) {
            deny.push(state_dir);
        }
    }
    let mut allow: Vec<&'static str> = SYSTEM_DENY_ZONE_ALLOW_EXCEPTIONS.to_vec();
    allow.push(app_state_dir(source_app));
    (deny, allow)
}

fn worker_deny_zone_allow_exceptions() -> Vec<&'static str> {
    let mut allow: Vec<&'static str> = SYSTEM_DENY_ZONE_ALLOW_EXCEPTIONS.to_vec();
    allow.extend(all_registered_app_state_dirs());
    allow
}

fn all_registered_app_state_dirs() -> [&'static str; 2] {
    [
        app_state_dir(af_models::transcode_apps::TranscodeAppId::Jellyfin),
        app_state_dir(af_models::transcode_apps::TranscodeAppId::Silo),
    ]
}

fn has_parent_dir_component(s: &str) -> bool {
    s.split('/').any(|seg| seg == "..")
}

fn normalized_path_depth(path: &str) -> usize {
    path.split('/')
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .count()
}

/// Deny-zone label reported for hidden entries below a home directory.
pub const HOME_DOT_PATH_DENY_LABEL: &str = "/home/<user>/.<hidden>";

/// `true` when a lexically normalized absolute path names a hidden entry (any component starting
/// with `.`) under `/home/`, including hidden top-level entries (`/home/.ecryptfs`,
/// `/home/.snapshots`) as well as user dotfiles (`/home/alice/.ssh/id_rsa`). Visible media paths
/// such as `/home/alice/Media/x.mkv` stay allowed.
fn is_home_dot_path(normalized_abs_path: &str) -> bool {
    let Some(rest) = normalized_abs_path.strip_prefix("/home/") else {
        return false;
    };
    rest.split('/')
        .filter(|c| !c.is_empty())
        .any(|c| c.starts_with('.'))
}

/// Checks whether a lexically normalized absolute path falls within any root in `deny_roots`
/// unless carved out by a strictly more specific root in `allow_exceptions` (deny wins ties).
fn matching_deny_root<'a>(
    normalized_abs_path: &str,
    deny_roots: &[&'a str],
    allow_exceptions: &[&str],
) -> Option<&'a str> {
    if is_home_dot_path(normalized_abs_path) {
        return Some(HOME_DOT_PATH_DENY_LABEL);
    }
    let mut best_deny: Option<(&'a str, usize)> = None;
    for &root in deny_roots {
        let trimmed = root.trim();
        if trimmed.is_empty() || trimmed == "/" {
            continue;
        }
        if path_within_root_component_boundary(normalized_abs_path, trimmed) {
            let depth = normalized_path_depth(trimmed);
            if best_deny.is_none_or(|(_, best_d)| depth > best_d) {
                best_deny = Some((trimmed, depth));
            }
        }
    }
    let (deny_root, deny_depth) = best_deny?;

    let mut best_allow_depth: usize = 0;
    for &allow in allow_exceptions {
        let trimmed = allow.trim();
        if trimmed.is_empty() || trimmed == "/" {
            continue;
        }
        if path_within_root_component_boundary(normalized_abs_path, trimmed) {
            let depth = normalized_path_depth(trimmed);
            if depth > best_allow_depth {
                best_allow_depth = depth;
            }
        }
    }

    if best_allow_depth > deny_depth {
        None
    } else {
        Some(deny_root)
    }
}

fn strip_outer_quotes(s: &str) -> &str {
    let trimmed = s.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('\'') && trimmed.ends_with('\''))
            || (trimmed.starts_with('"') && trimmed.ends_with('"')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

fn strip_trailing_bracket_pads(s: &str) -> Option<&str> {
    let trimmed = s.trim_end();
    if !trimmed.ends_with(']') {
        return None;
    }
    let mut end = trimmed.len();
    while end > 0 && trimmed.as_bytes()[end - 1] == b']' {
        let Some(open) = trimmed[..end].rfind('[') else {
            break;
        };
        end = open;
    }
    if end < trimmed.len() && end > 0 {
        Some(trimmed[..end].trim())
    } else {
        None
    }
}

fn record_path_like_candidate(raw: &str, out: &mut Vec<String>) {
    let candidate = strip_outer_quotes(raw);
    if candidate.is_empty() {
        return;
    }

    // Handle `file:` / `file:///` / `file://localhost/` / `file://<host>/...`
    if candidate
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("file:"))
    {
        let stripped = strip_file_scheme(candidate);
        if stripped != candidate {
            record_path_like_candidate(stripped, out);
        } else if candidate
            .get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("file://"))
        {
            if let Some(slash_idx) = candidate[7..].find('/') {
                record_path_like_candidate(&candidate[7 + slash_idx..], out);
            }
        }
    }

    // Handle FFmpeg wrapper protocols (`cache:`, `async:`, `crypto:`, `subfile*:`, `concat:`,
    // `crypto+file://...`, etc.).
    if let Some((raw_proto, _)) = candidate.split_once(':') {
        let proto = raw_proto.trim().to_ascii_lowercase();
        if proto == "concat"
            || proto == "subfile"
            || proto.starts_with("subfile,")
            || WRAPPER_PROTOCOLS.contains(&proto.as_str())
            || (proto.contains('+')
                && proto
                    .split('+')
                    .any(|p| WRAPPER_PROTOCOLS.contains(&p) || p == "file" || p == "concat"))
        {
            let mut unwrapped = Vec::new();
            unwrap_filesystem_specs(candidate, 0, &mut unwrapped);
            for item in unwrapped {
                if item != candidate && (item.starts_with('/') || has_parent_dir_component(&item)) {
                    push_unique(out, item);
                }
            }
        }
    }

    if candidate.starts_with('/') || has_parent_dir_component(candidate) {
        push_unique(out, candidate.to_string());
    }

    // Strip leading `[...]` (e.g. tee `[f=mpegts]/etc/pwn` or filter `[0:0]/etc/pwn`) and
    // trailing `[pad]` labels (e.g. `movie=/var/cache/silo[v]`).
    if candidate.starts_with('[') {
        if let Some(close) = find_tee_option_block_end(candidate).or_else(|| candidate.find(']')) {
            let after = candidate[close + 1..].trim();
            if !after.is_empty() {
                record_path_like_candidate(after, out);
            }
        }
    }
    if let Some(without_pads) = strip_trailing_bracket_pads(candidate) {
        record_path_like_candidate(without_pads, out);
    }
}

fn prev_colon_segment_is_non_file_uri_scheme(prev: &str) -> bool {
    let candidate = prev.rsplit('=').next().unwrap_or(prev).trim();
    if candidate.is_empty() || !is_valid_uri_scheme(candidate) {
        return false;
    }
    let lower = candidate.to_ascii_lowercase();
    lower != "file" && !lower.ends_with("+file")
}

fn collect_subvalues_from_piece(piece: &str, out: &mut Vec<String>) {
    let trimmed = piece.trim();
    if trimmed.is_empty() {
        return;
    }
    record_path_like_candidate(trimmed, out);

    if trimmed.starts_with('[') {
        if let Some(close) = find_tee_option_block_end(trimmed).or_else(|| trimmed.find(']')) {
            collect_subvalues_from_piece(&trimmed[1..close], out);
            collect_subvalues_from_piece(&trimmed[close + 1..], out);
        }
    }

    // Inspect every `key=value` suffix (handling nested `=` such as `subtitles=f=/var/cache/silo/...`
    // and `libvmaf=model=path=/var/cache/silo/...`).
    for (eq_idx, _) in trimmed.match_indices('=') {
        let rhs = &trimmed[eq_idx + 1..];
        record_path_like_candidate(rhs, out);
    }

    // Inspect `:`-delimited sub-values while not misclassifying `http://host/...` authority
    // segments as absolute filesystem paths (`//host/...`).
    let mut prev_seg: Option<&str> = None;
    for seg in trimmed.split(':') {
        let skip_uri_authority = seg.starts_with("//")
            && prev_seg.is_some_and(prev_colon_segment_is_non_file_uri_scheme);
        if !skip_uri_authority {
            record_path_like_candidate(seg, out);
            for (eq_idx, _) in seg.match_indices('=') {
                record_path_like_candidate(&seg[eq_idx + 1..], out);
            }
        }
        prev_seg = Some(seg);
    }
}

fn collect_deny_zone_candidates_for_string(raw: &str, out: &mut Vec<String>) {
    let mut variants = vec![raw.to_string()];
    if raw.contains('\\') {
        let one = unescape_one_filter_level(raw);
        if one != raw {
            variants.push(one.clone());
        }
        if one.contains('\\') {
            let full = unescape_filter_value(&one);
            if !variants.contains(&full) {
                variants.push(full);
            }
        }
    }

    for variant in &variants {
        collect_subvalues_from_piece(variant, out);
        // Quote/escape-aware splits first (keeps escaped colons/commas inside paths intact).
        for node in split_filtergraph_nodes(variant) {
            collect_subvalues_from_piece(node, out);
            for arg in split_filter_args(node) {
                collect_subvalues_from_piece(arg, out);
            }
        }
        for slave in split_tee_slaves(variant) {
            collect_subvalues_from_piece(slave, out);
        }
        // Raw delimiter scan (`;`, `,`, `|`, `'`, `"`) independent of quoting/option semantics.
        for piece in variant.split([';', ',', '|', '\'', '"']) {
            collect_subvalues_from_piece(piece, out);
        }
    }
}

/// Generic fail-closed deny-zone scanner (independent of FFmpeg option semantics).
///
/// Scans `cwd`, every value in `env_subset`, and every `args` token — including every `key=value`
/// value and every `:`/`|`/`,`/`;`/`'`/`"`-delimited sub-value inside option values and filter
/// strings — for path-like strings (absolute paths, `file:` / wrapper-protocol paths, or relative
/// paths containing a `..` component). Relative `..` paths are lexically resolved against `cwd`
/// and any positional output parent directories (catching muxer output-dir-relative escapes such
/// as `-hls_master_name ../../silo/x` even when `cwd = "/"`).
///
/// Returns `Some(reason)` when any candidate resolves into `deny_roots` (unless carved out by a
/// strictly more specific root in `allow_exceptions`) or when any input contains a NUL byte.
pub fn first_deny_zone_violation<S: AsRef<str>, K: AsRef<str>, V: AsRef<str>>(
    args: &[S],
    cwd: &str,
    env_subset: &[(K, V)],
    deny_roots: &[&str],
    allow_exceptions: &[&str],
) -> Option<String> {
    if deny_roots.is_empty() {
        return None;
    }

    if cwd.contains('\0') {
        return Some("cwd contains null byte".to_string());
    }

    let mut resolution_bases: Vec<String> = Vec::new();
    if cwd.starts_with('/') {
        let norm_cwd = normalize_lexical_absolute_path(cwd);
        if let Some(root) = matching_deny_root(&norm_cwd, deny_roots, allow_exceptions) {
            return Some(format!(
                "cwd '{norm_cwd}' lies inside restricted deny zone '{root}'"
            ));
        }
        push_unique(&mut resolution_bases, norm_cwd);
    }

    for entry in extract_output_paths_classified(args) {
        if entry.kind == OutputPathKind::Positional {
            if let Ok(resolved) = resolve_classified_output(&entry, cwd) {
                let norm = normalize_lexical_absolute_path(&resolved);
                if let Some(parent) = parent_dir_of_absolute_path(&norm) {
                    push_unique(&mut resolution_bases, parent);
                }
            }
        }
    }
    if !cwd.starts_with('/') {
        push_unique(&mut resolution_bases, "/".to_string());
    }

    let check_candidate = |source: &str, cand: &str| -> Option<String> {
        if cand.contains('\0') {
            return Some(format!("{source} contains null byte"));
        }
        if cand.starts_with('/') {
            let norm = normalize_lexical_absolute_path(cand);
            if let Some(root) = matching_deny_root(&norm, deny_roots, allow_exceptions) {
                return Some(format!(
                    "{source} path '{norm}' lies inside restricted deny zone '{root}'"
                ));
            }
            return None;
        }
        if has_parent_dir_component(cand) {
            // A relative `..` path resolves against the child's working directory, which may
            // differ between the controller (original cwd) and the worker (clamped cwd), so its
            // real target cannot be decided lexically here. Real Jellyfin/Silo jobs never use
            // relative parent traversal; reject it outright (fail closed).
            for base in &resolution_bases {
                let joined = format!("{}/{cand}", base.trim_end_matches('/'));
                let norm = normalize_lexical_absolute_path(&joined);
                if let Some(root) = matching_deny_root(&norm, deny_roots, allow_exceptions) {
                    return Some(format!(
                        "{source} relative path '{cand}' resolves to '{norm}' inside restricted deny zone '{root}'"
                    ));
                }
            }
            return Some(format!(
                "{source} relative path '{cand}' uses parent-directory traversal"
            ));
        }
        None
    };

    // 1. Scan all env_subset values.
    for (k, v) in env_subset {
        let key = k.as_ref();
        let val = v.as_ref();
        if key.contains('\0') || val.contains('\0') {
            return Some(format!("env {key} contains null byte"));
        }
        let mut candidates = Vec::new();
        if key == "FONTCONFIG_PATH" {
            for entry in val.split(':') {
                collect_deny_zone_candidates_for_string(entry, &mut candidates);
            }
        } else {
            collect_deny_zone_candidates_for_string(val, &mut candidates);
        }
        let source = format!("env {key}");
        for cand in &candidates {
            if let Some(reason) = check_candidate(&source, cand) {
                return Some(reason);
            }
        }
    }

    // 2. Scan all argv tokens and their delimited/key=value sub-values.
    for arg in args {
        let raw = arg.as_ref();
        if raw.contains('\0') {
            return Some("argv contains null byte".to_string());
        }
        let mut candidates = Vec::new();
        collect_deny_zone_candidates_for_string(raw, &mut candidates);
        for cand in &candidates {
            if let Some(reason) = check_candidate("argv", cand) {
                return Some(reason);
            }
        }
    }

    // 3. Also check structured referenced paths (handles relative non-`..` paths anchored to
    //    `cwd` or muxer output directories).
    for referenced in extract_referenced_paths(args, cwd) {
        if let Some(reason) = check_candidate("argv", &referenced) {
            return Some(reason);
        }
    }

    None
}

/// Evaluates whether the dispatcher should force a job to `Frame::RunLocal` before starting a
/// remote worker session, returning a short human-readable reason when local execution is required.
///
/// Uses the explicitly attributed `source_app` (when `Some`) to derive deny-zone exceptions so
/// custom-root Jellyfin/Silo deployments referencing their own `/var/lib/<app>` state dir are
/// not forced local. When `source_app` is `None`, falls back to inferring app roots from
/// `exported_roots`.
pub fn dispatcher_force_local_reason_for_app<S: AsRef<str>>(
    source_app: Option<af_models::transcode_apps::TranscodeAppId>,
    args: &[S],
    cwd: &str,
    exported_roots: &[&str],
) -> Option<String> {
    if is_probe(args) {
        return Some("probe or synthetic smoke-test invocation".to_string());
    }
    if is_local_only_pipe_or_copy_job(args) {
        return Some("local-only stream-copy or non-video pipe/null invocation".to_string());
    }

    let (deny_roots, allow_exceptions) = if let Some(app) = source_app {
        deny_zones_for_app(app)
    } else {
        let mut matched_apps: Vec<af_models::transcode_apps::TranscodeAppId> = Vec::new();
        for root in exported_roots {
            if let Some(app) = af_models::transcode_apps::app_for_path(root) {
                push_unique(&mut matched_apps, app);
            }
        }
        let mut deny_roots: Vec<&'static str> = SYSTEM_DENY_ZONE_ROOTS.to_vec();
        let mut allow_exceptions: Vec<&'static str> = SYSTEM_DENY_ZONE_ALLOW_EXCEPTIONS.to_vec();
        if !matched_apps.is_empty() {
            for &app in &matched_apps {
                allow_exceptions.push(app_state_dir(app));
            }
            for other in af_models::transcode_apps::TranscodeAppId::ALL {
                if !matched_apps.contains(&other) {
                    let cache_root = other.descriptor().cache_root;
                    if !deny_roots.contains(&cache_root) {
                        deny_roots.push(cache_root);
                    }
                    let state_dir = app_state_dir(other);
                    if !deny_roots.contains(&state_dir) {
                        deny_roots.push(state_dir);
                    }
                }
            }
        }
        (deny_roots, allow_exceptions)
    };
    let empty_env: &[(&str, &str)] = &[];
    if let Some(reason) =
        first_deny_zone_violation(args, cwd, empty_env, &deny_roots, &allow_exceptions)
    {
        return Some(reason);
    }

    if !exported_roots.is_empty() {
        if let Some(outside) = first_output_path_outside_roots(args, cwd, exported_roots) {
            return Some(format!(
                "output path '{outside}' is outside exported transcode roots"
            ));
        }
    }
    None
}

/// Evaluates whether the dispatcher should force a job to `Frame::RunLocal` before starting a
/// remote worker session, inferring app state-dir exceptions from `exported_roots`.
///
/// Callers that already know the attributed `source_app` should prefer
/// [`dispatcher_force_local_reason_for_app`].
pub fn dispatcher_force_local_reason<S: AsRef<str>>(
    args: &[S],
    cwd: &str,
    exported_roots: &[&str],
) -> Option<String> {
    dispatcher_force_local_reason_for_app(None, args, cwd, exported_roots)
}

fn parse_hwaccel_name(raw: &str) -> Option<HwAccel> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "vaapi" | "vaapi_vld" => Some(HwAccel::Vaapi),
        "qsv" => Some(HwAccel::Qsv),
        "cuda" | "cuvid" | "nvdec" => Some(HwAccel::Cuda),
        "opencl" => Some(HwAccel::OpenCl),
        "vulkan" => Some(HwAccel::Vulkan),
        "drm" | "drm_prime" => Some(HwAccel::Drm),
        _ => None,
    }
}

fn hwaccel_from_codec_name(codec: &str) -> Option<HwAccel> {
    let lower = codec.trim().to_ascii_lowercase();
    if lower.ends_with("_vaapi") {
        Some(HwAccel::Vaapi)
    } else if lower.ends_with("_qsv") {
        Some(HwAccel::Qsv)
    } else if lower.ends_with("_nvenc") || lower.ends_with("_cuvid") || lower.ends_with("_cuda") {
        Some(HwAccel::Cuda)
    } else if lower.ends_with("_vulkan") {
        Some(HwAccel::Vulkan)
    } else {
        None
    }
}

/// Parses an `-init_hw_device` specification (`type[=name][:device[,opts...]]` or `type[=name]@source`).
fn parse_init_hw_device(spec: &str) -> (Option<HwAccel>, Option<&str>) {
    let (head, rest_opt) = match spec.find(':') {
        Some(colon_idx) => {
            let before = &spec[..colon_idx];
            // If `@source` appears before `:`, there is no `:device` path.
            if before.contains('@') {
                (spec, None)
            } else {
                (before, Some(&spec[colon_idx + 1..]))
            }
        }
        None => (spec, None),
    };

    let type_and_name = head.split('@').next().unwrap_or(head);
    let hw_type = type_and_name.split('=').next().unwrap_or(type_and_name);
    let hwaccel = parse_hwaccel_name(hw_type);

    let device = rest_opt
        .map(|rest| rest.split(',').next().unwrap_or(rest))
        .filter(|dev| !dev.is_empty());

    (hwaccel, device)
}

/// Splits an `ffmpeg` filtergraph into individual filter expressions on `,` and `;`,
/// respecting `'...'`, `"..."`, and `\` escaping so paths inside `subtitles=...` are never split.
fn split_filtergraph_nodes(graph: &str) -> Vec<&str> {
    let mut nodes = Vec::new();
    let bytes = graph.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        match b {
            b'\\' if !in_single => {
                escaped = true;
            }
            b'\'' if !in_double => {
                in_single = !in_single;
            }
            b'"' if !in_single => {
                in_double = !in_double;
            }
            b',' | b';' if !in_single && !in_double => {
                nodes.push(&graph[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start <= graph.len() {
        nodes.push(&graph[start..]);
    }
    nodes
}

/// Strips leading `[pad]` labels from a single filter node expression.
fn strip_leading_pads(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if !s.starts_with('[') {
            return s;
        }
        let Some(end) = s.find(']') else {
            return s;
        };
        s = &s[end + 1..];
    }
}

/// Splits a filter node into `(filter_name, Option<filter_args>)`, stripping `@instance` and trailing `[pads]`.
fn parse_filter_node(node: &str) -> Option<(&str, Option<&str>)> {
    let trimmed = strip_leading_pads(node).trim();
    if trimmed.is_empty() {
        return None;
    }

    // Find first `=` or `[` outside quotes to isolate the filter name.
    let bytes = trimmed.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut split_eq: Option<usize> = None;
    let mut trailing_pad_start: Option<usize> = None;

    for (idx, &b) in bytes.iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        match b {
            b'\\' if !in_single => escaped = true,
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'=' if !in_single && !in_double && split_eq.is_none() => {
                split_eq = Some(idx);
                break;
            }
            b'[' if !in_single && !in_double && split_eq.is_none() => {
                trailing_pad_start = Some(idx);
                break;
            }
            _ => {}
        }
    }

    let (raw_name, raw_args) = if let Some(eq_idx) = split_eq {
        (&trimmed[..eq_idx], Some(&trimmed[eq_idx + 1..]))
    } else if let Some(pad_idx) = trailing_pad_start {
        (&trimmed[..pad_idx], None)
    } else {
        (trimmed, None)
    };

    // Strip optional `@instance_name` suffix from the filter name.
    let name = raw_name.split('@').next().unwrap_or(raw_name).trim();
    if name.is_empty() {
        return None;
    }

    // Strip any trailing `[output_pad]` labels from `raw_args` (outside quotes).
    let args = raw_args.map(|a| {
        let mut cut = a.len();
        let ab = a.as_bytes();
        let mut s_q = false;
        let mut d_q = false;
        let mut esc = false;
        let mut last_unquoted_bracket = None;
        let mut closed_pad = false;
        for (idx, &b) in ab.iter().enumerate() {
            if esc {
                esc = false;
                continue;
            }
            match b {
                b'\\' if !s_q => esc = true,
                b'\'' if !d_q => s_q = !s_q,
                b'"' if !s_q => d_q = !d_q,
                b'[' if !s_q && !d_q => {
                    if last_unquoted_bracket.is_none() {
                        last_unquoted_bracket = Some(idx);
                    }
                    closed_pad = false;
                }
                b']' if !s_q && !d_q => closed_pad = last_unquoted_bracket.is_some(),
                other if !s_q && !d_q && closed_pad && !other.is_ascii_whitespace() => {
                    last_unquoted_bracket = None;
                    closed_pad = false;
                }
                _ => {}
            }
        }
        if let Some(idx) = last_unquoted_bracket {
            if a[idx..].trim_end().ends_with(']') {
                cut = idx;
            }
        }
        a[..cut].trim()
    });

    Some((name, args))
}

fn hwaccel_from_filter_name(name_lower: &str) -> Option<HwAccel> {
    if name_lower.ends_with("_vaapi") {
        Some(HwAccel::Vaapi)
    } else if name_lower.ends_with("_qsv") {
        Some(HwAccel::Qsv)
    } else if name_lower.ends_with("_cuda")
        || name_lower.ends_with("_cuvid")
        || name_lower.ends_with("_npp")
    {
        Some(HwAccel::Cuda)
    } else if name_lower.ends_with("_opencl") {
        Some(HwAccel::OpenCl)
    } else if name_lower.ends_with("_vulkan") || name_lower == "libplacebo" {
        Some(HwAccel::Vulkan)
    } else {
        None
    }
}

fn push_unique<T: PartialEq>(vec: &mut Vec<T>, item: T) {
    if !vec.contains(&item) {
        vec.push(item);
    }
}

/// Inspects a video filtergraph string without ever scanning subtitle/file path option values.
fn inspect_filtergraph(graph: &str, cap: &mut Capability) {
    for raw_node in split_filtergraph_nodes(graph) {
        let Some((name, args_opt)) = parse_filter_node(raw_node) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();

        if lower == "tonemap_vaapi" {
            cap.requires_vaapi_tonemap = true;
        }

        if let Some(hw) = hwaccel_from_filter_name(&lower) {
            if hw == HwAccel::Vulkan {
                cap.requires_vulkan_compute = true;
            }
            push_unique(&mut cap.required_hwaccels, hw);
            push_unique(&mut cap.filters, lower);
            continue;
        }

        // Only inspect structured hardware options on `hwmap`, `hwupload`, and `format` filters.
        // Subtitle/file filters (`subtitles`, `ass`, `drawtext`, `movie`, `lut3d`, ...) are never
        // scanned for hardware keywords so filenames like `/media/vaapi_cuda.ass` never false-match.
        match lower.as_str() {
            "hwmap" | "hwupload" => {
                if let Some(args) = args_opt {
                    for kv in args.split(':') {
                        if let Some((k, v)) = kv.split_once('=') {
                            if k.trim().eq_ignore_ascii_case("derive_device") {
                                if let Some(hw) = parse_hwaccel_name(v) {
                                    if hw == HwAccel::Vulkan {
                                        cap.requires_vulkan_compute = true;
                                    }
                                    push_unique(&mut cap.required_hwaccels, hw);
                                    push_unique(
                                        &mut cap.filters,
                                        format!("{lower}:{}", hw.as_str()),
                                    );
                                }
                            }
                        }
                    }
                }
            }
            "format" => {
                if let Some(args) = args_opt {
                    let pix_list = args
                        .split(':')
                        .next()
                        .unwrap_or(args)
                        .strip_prefix("pix_fmts=")
                        .unwrap_or(args.split(':').next().unwrap_or(args));
                    for fmt_tok in pix_list.split('|') {
                        if let Some(hw) = parse_hwaccel_name(fmt_tok) {
                            push_unique(&mut cap.required_hwaccels, hw);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Infers required hardware acceleration, video encoder, hardware filters, and render nodes
/// from real Jellyfin `ffmpeg` command-line arguments.
pub fn required_capability<S: AsRef<str>>(args: &[S]) -> Capability {
    let mut cap = Capability::default();

    // Locate the index of the LAST `-i` option so we accurately separate input decoders from
    // output encoders (in ffmpeg CLI semantics, options before `-i` apply to inputs, options
    // after the last `-i` apply to outputs).
    let mut last_input_idx: Option<usize> = None;
    {
        let mut idx = 0usize;
        while idx < args.len() {
            let arg = args[idx].as_ref();
            if arg == "--" {
                break;
            }
            if base_option_name(arg) == "-i" {
                last_input_idx = Some(idx);
                idx += 2;
                continue;
            }
            if option_takes_value(arg) {
                idx += 2;
                continue;
            }
            idx += 1;
        }
    }

    let mut explicit_primary_hwaccel: Option<HwAccel> = None;

    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_ref();
        if arg == "--" {
            break;
        }
        let next = args.get(i + 1).map(AsRef::as_ref);

        if is_hwaccel_flag(arg) {
            if let Some(val) = next {
                if let Some(hw) = parse_hwaccel_name(val) {
                    push_unique(&mut cap.required_hwaccels, hw);
                    explicit_primary_hwaccel = Some(hw);
                    if hw == HwAccel::Vulkan {
                        cap.requires_vulkan_video = true;
                        cap.requires_vulkan_video_decode = true;
                    } else if matches!(hw, HwAccel::Vaapi | HwAccel::Qsv | HwAccel::Cuda) {
                        cap.requires_non_vulkan_hw_decode = true;
                    }
                }
                i += 2;
                continue;
            }
        } else if is_hwaccel_output_format_flag(arg) {
            if let Some(val) = next {
                if let Some(hw) = parse_hwaccel_name(val) {
                    push_unique(&mut cap.required_hwaccels, hw);
                    if hw == HwAccel::Vulkan {
                        cap.requires_vulkan_video = true;
                        cap.requires_vulkan_video_decode = true;
                    } else if matches!(hw, HwAccel::Vaapi | HwAccel::Qsv | HwAccel::Cuda) {
                        cap.requires_non_vulkan_hw_decode = true;
                    }
                }
                i += 2;
                continue;
            }
        } else if base_option_name(arg) == "-init_hw_device" {
            if let Some(val) = next {
                let (hw_opt, dev_opt) = parse_init_hw_device(val);
                if let Some(hw) = hw_opt {
                    push_unique(&mut cap.required_hwaccels, hw);
                }
                if let Some(dev) = dev_opt.filter(|d| is_valid_render_node_path(d)) {
                    push_unique(&mut cap.render_nodes, dev.to_string());
                }
                i += 2;
                continue;
            }
        } else if base_option_name(arg) == "-vaapi_device" {
            push_unique(&mut cap.required_hwaccels, HwAccel::Vaapi);
            if let Some(val) = next {
                if is_valid_render_node_path(val) {
                    push_unique(&mut cap.render_nodes, val.to_string());
                }
                i += 2;
                continue;
            }
        } else if base_option_name(arg) == "-qsv_device" {
            push_unique(&mut cap.required_hwaccels, HwAccel::Qsv);
            if let Some(val) = next {
                if is_valid_render_node_path(val) {
                    push_unique(&mut cap.render_nodes, val.to_string());
                }
                i += 2;
                continue;
            }
        } else if is_hwaccel_device_flag(arg) {
            if let Some(val) = next {
                if is_valid_render_node_path(val) {
                    push_unique(&mut cap.render_nodes, val.to_string());
                }
                i += 2;
                continue;
            }
        } else if is_video_codec_flag(arg) {
            if let Some(val) = next {
                let is_output_section = last_input_idx.is_none_or(|input_pos| i > input_pos + 1);
                if is_output_section {
                    if !val.eq_ignore_ascii_case("copy") || cap.encoder.is_none() {
                        cap.encoder = Some(val.to_string());
                    }
                } else {
                    let lower = val.trim().to_ascii_lowercase();
                    if !lower.is_empty() && lower != "copy" {
                        if lower.ends_with("_qsv") || lower.ends_with("_cuvid") {
                            cap.requires_non_vulkan_hw_decode = true;
                        }
                        cap.decoder = Some(lower);
                    }
                }
                if let Some(hw) = hwaccel_from_codec_name(val) {
                    push_unique(&mut cap.required_hwaccels, hw);
                    if hw == HwAccel::Vulkan {
                        cap.requires_vulkan_video = true;
                        if !is_output_section {
                            cap.requires_vulkan_video_decode = true;
                        }
                    }
                }
                i += 2;
                continue;
            }
        } else if is_video_filter_flag(arg) {
            if let Some(val) = next {
                inspect_filtergraph(val, &mut cap);
                i += 2;
                continue;
            }
        } else if option_takes_value(arg) {
            i += 2;
            continue;
        }

        i += 1;
    }

    if cap.required_hwaccels.contains(&HwAccel::Vulkan) && !cap.requires_vulkan_video {
        cap.requires_vulkan_compute = true;
    }

    // Choose deterministic primary `hwaccel`:
    // 1. Output hardware encoder backend (e.g. `hevc_qsv` -> `Qsv`, `h264_vaapi` -> `Vaapi`, `h264_nvenc` -> `Cuda`)
    // 2. Explicit `-hwaccel` option
    // 3. Highest-priority backend in `required_hwaccels`
    cap.hwaccel = cap
        .encoder
        .as_deref()
        .and_then(hwaccel_from_codec_name)
        .or(explicit_primary_hwaccel)
        .or_else(|| {
            cap.required_hwaccels
                .iter()
                .copied()
                .max_by_key(|hw| hw.primary_rank())
        });

    cap
}

fn rewrite_init_hw_device_spec(spec: &str, from: Option<&str>, to: &str) -> String {
    let Some(colon_idx) = spec.find(':') else {
        return spec.to_string();
    };
    let head = &spec[..colon_idx];
    // Derived device spec (`qsv=qs@va`) has no `:device` path.
    if head.contains('@') {
        return spec.to_string();
    }
    let rest = &spec[colon_idx + 1..];
    let (device, tail) = match rest.find(',') {
        Some(comma_idx) => (&rest[..comma_idx], &rest[comma_idx..]),
        None => (rest, ""),
    };

    let should_replace = match from {
        Some(exact_from) => device == exact_from,
        None => is_valid_render_node_path(device),
    };
    if should_replace {
        format!("{head}:{to}{tail}")
    } else {
        spec.to_string()
    }
}

fn rewrite_render_node_internal<S: AsRef<str>>(
    args: &[S],
    from: Option<&str>,
    to: &str,
) -> Vec<String> {
    if let Some(f) = from {
        if f.is_empty() || f == to {
            return args.iter().map(|s| s.as_ref().to_string()).collect();
        }
    }

    let mut out: Vec<String> = Vec::with_capacity(args.len());
    let mut i = 0usize;
    let mut after_double_dash = false;

    while i < args.len() {
        let arg = args[i].as_ref();
        out.push(arg.to_string());

        if after_double_dash {
            i += 1;
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            i += 1;
            continue;
        }

        let base_arg = base_option_name(arg);
        if base_arg == "-vaapi_device" || base_arg == "-qsv_device" || is_hwaccel_device_flag(arg) {
            if let Some(val) = args.get(i + 1).map(AsRef::as_ref) {
                let matches = match from {
                    Some(exact_from) => val == exact_from,
                    None => is_valid_render_node_path(val),
                };
                out.push(if matches {
                    to.to_string()
                } else {
                    val.to_string()
                });
                i += 2;
                continue;
            }
        } else if base_arg == "-init_hw_device" {
            if let Some(val) = args.get(i + 1).map(AsRef::as_ref) {
                out.push(rewrite_init_hw_device_spec(val, from, to));
                i += 2;
                continue;
            }
        } else if option_takes_value(arg) {
            // Preserve all non-device option values untouched (inputs, metadata, filtergraphs, subtitles).
            if let Some(val) = args.get(i + 1).map(AsRef::as_ref) {
                out.push(val.to_string());
                i += 2;
                continue;
            }
        }

        i += 1;
    }

    out
}

/// Replaces exact render-node device tokens matching `from` with `to` ONLY in recognized
/// `ffmpeg` hardware device positions (`-vaapi_device`, `-qsv_device`, `-hwaccel_device*`,
/// and the `:device` slot of `-init_hw_device`).
///
/// Media paths, subtitle paths, filter arguments, metadata values, and prefix-colliding tokens
/// such as `/dev/dri/renderD1280` are never modified.
pub fn rewrite_render_node<S: AsRef<str>>(args: &[S], from: &str, to: &str) -> Vec<String> {
    rewrite_render_node_internal(args, Some(from), to)
}

/// Replaces any valid `/dev/dri/renderD<digits>` device token in recognized hardware device
/// positions with `to`.
pub fn rewrite_any_render_node<S: AsRef<str>>(args: &[S], to: &str) -> Vec<String> {
    rewrite_render_node_internal(args, None, to)
}

fn is_valid_uri_scheme(scheme: &str) -> bool {
    let mut bytes = scheme.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
}

fn is_protocol_whitelist_flag(flag: &str) -> bool {
    base_option_name(flag) == "-protocol_whitelist" || flag.starts_with("-protocol_whitelist=")
}

fn is_any_filter_flag(flag: &str) -> bool {
    matches!(
        base_option_name(flag),
        "-vf" | "-af" | "-filter" | "-filter_complex" | "-lavfi"
    )
}

fn is_url_option_flag(flag: &str) -> bool {
    is_file_output_option_flag(flag) || is_file_input_option_flag(flag)
}

/// Returns `true` when a `-protocol_whitelist` value contains only allowed local-only protocols.
pub fn is_allowed_local_protocol_whitelist(value: &str) -> bool {
    let mut count = 0usize;
    for raw_proto in value.split(',') {
        let proto = raw_proto.trim().to_ascii_lowercase();
        if proto.is_empty() || !ALLOWED_LOCAL_PROTOCOLS.contains(&proto.as_str()) {
            return false;
        }
        count += 1;
    }
    count > 0
}

fn spec_uses_network_protocol(spec: &str, depth: usize) -> bool {
    if depth >= MAX_PROTOCOL_WRAPPER_DEPTH {
        return true;
    }
    if spec.is_empty()
        || spec == "-"
        || spec.starts_with('/')
        || spec.starts_with("./")
        || spec.starts_with("../")
    {
        return false;
    }

    let Some((raw_proto, rest)) = spec.split_once(':') else {
        return false;
    };

    // FFmpeg `subfile` supports inline option syntax before `:`, e.g.
    // `subfile,,start,0,end,1024,,:http://example.com/a.mkv`.
    if raw_proto.eq_ignore_ascii_case("subfile")
        || raw_proto.to_ascii_lowercase().starts_with("subfile,")
    {
        return spec_uses_network_protocol(rest, depth + 1);
    }

    if !is_valid_uri_scheme(raw_proto) {
        return false;
    }

    let proto = raw_proto.to_ascii_lowercase();

    if rest.starts_with("//") {
        if proto == "file" {
            return false;
        }
        if proto.contains('+') {
            let parts: Vec<&str> = proto.split('+').collect();
            let all_local_chain = parts.len() >= 2
                && parts.last() == Some(&"file")
                && parts[..parts.len() - 1]
                    .iter()
                    .all(|p| matches!(*p, "crypto" | "async" | "cache" | "subfile"));
            return !all_local_chain;
        }
        // Any other `<scheme>://` (http, https, rtsp, udp, unix, gopher, hls+http, etc.)
        // is treated as a network/remote/socket protocol.
        return true;
    }

    // Single-colon `<proto>:<rest>` without `//`.
    if proto == "concat" {
        return rest
            .split('|')
            .any(|segment| spec_uses_network_protocol(segment, depth + 1));
    }

    if proto == "tee" {
        return output_spec_uses_network_protocol_depth(rest, true, depth + 1);
    }

    if WRAPPER_PROTOCOLS.contains(&proto.as_str()) {
        return spec_uses_network_protocol(rest, depth + 1);
    }

    if proto.contains('+') {
        let parts: Vec<&str> = proto.split('+').collect();
        if parts.iter().any(|p| NETWORK_PROTOCOLS.contains(p)) {
            return true;
        }
        if parts.iter().all(|p| !p.is_empty()) {
            if parts.contains(&"concat") {
                return rest
                    .split('|')
                    .any(|segment| spec_uses_network_protocol(segment, depth + 1));
            }
            if parts.contains(&"tee") {
                return output_spec_uses_network_protocol_depth(rest, true, depth + 1);
            }
            if parts
                .iter()
                .all(|p| WRAPPER_PROTOCOLS.contains(p) || LOCAL_BASE_PROTOCOLS.contains(p))
            {
                if parts.iter().any(|p| WRAPPER_PROTOCOLS.contains(p)) {
                    return spec_uses_network_protocol(rest, depth + 1);
                }
                return false;
            }
        }
        return false;
    }

    if NETWORK_PROTOCOLS.contains(&proto.as_str()) {
        return true;
    }

    if LOCAL_BASE_PROTOCOLS.contains(&proto.as_str()) {
        return false;
    }

    // Unknown single-colon prefixes without `//` (such as local filenames `Movie: Part 1.mkv`)
    // are not network protocols.
    false
}

/// Checks an output specification, including FFmpeg `-f tee`, `-f fifo -fifo_format tee`, and
/// `tee:` protocol syntax (`[opts]url|[opts]url`).
fn output_spec_uses_network_protocol(spec: &str, is_tee: bool) -> bool {
    output_spec_uses_network_protocol_depth(spec, is_tee, 0)
}

fn output_spec_uses_network_protocol_depth(spec: &str, is_tee: bool, depth: usize) -> bool {
    if depth >= MAX_PROTOCOL_WRAPPER_DEPTH {
        return true;
    }
    if spec_uses_network_protocol(spec, depth) {
        return true;
    }
    if is_tee || spec.starts_with('[') || spec.contains('|') {
        for segment in split_tee_slaves(spec) {
            let trimmed = segment.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(after_open) = trimmed.strip_prefix('[') {
                let Some(close) = find_tee_option_block_end(trimmed) else {
                    if spec_uses_network_protocol(after_open, depth + 1) {
                        return true;
                    }
                    continue;
                };
                let opts = &trimmed[1..close];
                for part in split_filter_args(opts) {
                    if let Some((_, v)) = part.trim().split_once('=') {
                        let val = unescape_filter_value(v);
                        if spec_uses_network_protocol(&val, depth + 1) {
                            return true;
                        }
                    }
                }
                let candidate = trimmed[close + 1..].trim();
                if spec_uses_network_protocol(candidate, depth + 1) {
                    return true;
                }
            } else if spec_uses_network_protocol(trimmed, depth + 1) {
                return true;
            }
        }
    }
    false
}

fn format_opts_use_network_protocol(raw: &str) -> bool {
    let check = |s: &str| {
        for part in split_filter_args(s) {
            if let Some((_, v)) = part.trim().split_once('=') {
                let val = unescape_filter_value(v);
                if output_spec_uses_network_protocol(&val, false) {
                    return true;
                }
            }
        }
        false
    };
    if check(raw) {
        return true;
    }
    if raw.contains('\\') {
        let unescaped = unescape_one_filter_level(raw);
        if check(&unescaped) {
            return true;
        }
    }
    false
}

/// Splits a filter's argument string on unquoted, unescaped `:`.
fn split_filter_args(args: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let bytes = args.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        match b {
            b'\\' if !in_single => escaped = true,
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b':' if !in_single && !in_double => {
                parts.push(&args[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start <= args.len() {
        parts.push(&args[start..]);
    }
    parts
}

/// Unquotes and unescapes an FFmpeg filter argument value (such as `http\://...` or `'https://...'`).
fn unescape_filter_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        return trimmed[1..trimmed.len() - 1].to_string();
    }
    let body = if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            } else {
                out.push('\\');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn is_ascii_filter_option_key(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// Performs one level of FFmpeg `av_get_token` backslash unescaping (outside single quotes)
/// so double-escaped filter arguments such as `movie=filename=http\\://169.254.169.254\\:80/a.mp4`
/// normalize cleanly to `filename=http\://169.254.169.254\:80/a.mp4` before `split_filter_args`.
fn unescape_one_filter_level(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    let mut in_single = false;
    while let Some(ch) = chars.next() {
        if ch == '\'' {
            in_single = !in_single;
            out.push(ch);
        } else if ch == '\\' && !in_single {
            if let Some(next) = chars.next() {
                out.push(next);
            } else {
                out.push('\\');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn filter_node_args_use_network_protocol(lower: &str, args: &str) -> bool {
    let positional_url = matches!(
        lower,
        "movie" | "amovie" | "subtitles" | "ass" | "lut3d" | "sendcmd" | "asendcmd"
    );
    let short_f_is_url = positional_url || matches!(lower, "psnr" | "ssim" | "apsnr" | "ssim360");
    for (idx, part) in split_filter_args(args).into_iter().enumerate() {
        let trimmed = part.trim();
        let candidate = if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim();
            if is_filter_file_option_key(key)
                || (short_f_is_url && key.eq_ignore_ascii_case("f"))
                || (lower == "vidstabdetect" && key.eq_ignore_ascii_case("result"))
            {
                Some(unescape_filter_value(v))
            } else if positional_url && idx == 0 && !is_ascii_filter_option_key(key) {
                // Positional URL containing `=` in query parameters (e.g. `movie=https\://host/a?k=v`).
                Some(unescape_filter_value(trimmed))
            } else {
                None
            }
        } else if positional_url && idx == 0 {
            Some(unescape_filter_value(trimmed))
        } else {
            None
        };
        if let Some(val) = candidate {
            if spec_uses_network_protocol(&val, 0) {
                return true;
            }
        }
    }
    false
}

/// Inspects an FFmpeg filtergraph for network filters (`zmq`/`azmq`) or file-loading filters
/// (`movie`, `amovie`, `subtitles`, `ass`, `lut3d`, `sendcmd`, `asendcmd`, `drawtext` file params)
/// referencing remote/network URLs.
fn filtergraph_uses_network_protocol(graph: &str) -> bool {
    for raw_node in split_filtergraph_nodes(graph) {
        let Some((name, args_opt)) = parse_filter_node(raw_node) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if matches!(lower.as_str(), "zmq" | "azmq") {
            return true;
        }
        let Some(args) = args_opt else {
            continue;
        };
        if filter_node_args_use_network_protocol(&lower, args) {
            return true;
        }
        if args.contains('\\') {
            let unescaped = unescape_one_filter_level(args);
            if filter_node_args_use_network_protocol(&lower, &unescaped) {
                return true;
            }
        }
    }
    false
}

/// Returns `true` if `args` contains any `-protocol_whitelist` flag whose value is missing,
/// empty, malformed, or permits any protocol outside [`ALLOWED_LOCAL_PROTOCOLS`].
pub fn has_disallowed_protocol_whitelist<S: AsRef<str>>(args: &[S]) -> bool {
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_ref();
        if arg == "--" {
            break;
        }
        if let Some(val) = arg.strip_prefix("-protocol_whitelist=") {
            if !is_allowed_local_protocol_whitelist(val) {
                return true;
            }
            i += 1;
            continue;
        }
        if base_option_name(arg) == "-protocol_whitelist" {
            let Some(val) = args.get(i + 1).map(AsRef::as_ref) else {
                return true;
            };
            if !is_allowed_local_protocol_whitelist(val) {
                return true;
            }
            i += 2;
            continue;
        }
        if option_takes_value(arg) {
            i += 2;
            continue;
        }
        i += 1;
    }
    false
}

/// Returns `true` when `args` references any network, remote, or Unix-socket FFmpeg protocol
/// (including nested wrapper specs like `async:http://`, `cache:https://`, `crypto:http://`,
/// `subfile:http://`, `concat:http://...`, compound `hls+http://`, filtergraph URLs, URL-taking
/// options such as `-progress http://...`, positional network outputs, or a caller-supplied
/// `-protocol_whitelist` permitting non-local schemes).
///
/// Local paths (`file://`, `file:/...`, `/media/Movie: Part 1.mkv`), timestamps (`00:01:23`),
/// `pipe:0`, `fd:0`, `-`, `data:`, metadata values, and local-only whitelists return `false`.
pub fn has_network_input<S: AsRef<str>>(args: &[S]) -> bool {
    let (_, last_input_idx) = find_first_and_last_input_idx(args);
    let mut i = 0usize;
    let mut after_double_dash = false;
    let mut prev_format: Option<&str> = None;
    let mut prev_fifo_format: Option<&str> = None;

    while i < args.len() {
        let arg = args[i].as_ref();
        if after_double_dash {
            let is_tee = prev_format.is_some_and(|fmt| fmt.eq_ignore_ascii_case("tee"))
                || (prev_format.is_some_and(|fmt| fmt.eq_ignore_ascii_case("fifo"))
                    && prev_fifo_format.is_some_and(|fmt| fmt.eq_ignore_ascii_case("tee")));
            if output_spec_uses_network_protocol(arg, is_tee) {
                return true;
            }
            prev_format = None;
            prev_fifo_format = None;
            i += 1;
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            i += 1;
            continue;
        }

        let next = args.get(i + 1).map(AsRef::as_ref);
        let base_arg = base_option_name(arg);

        if let Some(val) = arg.strip_prefix("-protocol_whitelist=") {
            if !is_allowed_local_protocol_whitelist(val) {
                return true;
            }
            i += 1;
            continue;
        }
        if is_protocol_whitelist_flag(arg) {
            let Some(val) = next else {
                return true;
            };
            if !is_allowed_local_protocol_whitelist(val) {
                return true;
            }
            i += 2;
            continue;
        }

        if base_arg == "-i" {
            if let Some(val) = next {
                if spec_uses_network_protocol(val, 0) {
                    return true;
                }
                if prev_format.is_some_and(|fmt| fmt.eq_ignore_ascii_case("lavfi"))
                    && filtergraph_uses_network_protocol(val)
                {
                    return true;
                }
                prev_format = None;
                prev_fifo_format = None;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        if base_arg == "-f" {
            if let Some(val) = next {
                prev_format = Some(val);
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        if base_arg == "-fifo_format" {
            if let Some(val) = next {
                prev_fifo_format = Some(val);
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        if base_arg == "-format_opts" {
            if let Some(val) = next {
                if format_opts_use_network_protocol(val) {
                    return true;
                }
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        if is_any_filter_flag(arg) || base_arg == "-graph" {
            if let Some(val) = next {
                if filtergraph_uses_network_protocol(val) {
                    return true;
                }
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        if is_url_option_flag(arg) {
            if let Some(val) = next {
                if spec_uses_network_protocol(val, 0) {
                    return true;
                }
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        if base_arg == "-http_proxy" {
            if let Some(val) = next {
                if !val.trim().is_empty() {
                    return true;
                }
                i += 2;
                continue;
            }
            return true;
        }

        let in_output_or_no_input = last_input_idx.is_none_or(|pos| i > pos + 1);
        if option_takes_value(arg) && !would_swallow_final_output(args, i, in_output_or_no_input) {
            i += 2;
            continue;
        }

        if !arg.starts_with('-') {
            let is_tee = prev_format.is_some_and(|fmt| fmt.eq_ignore_ascii_case("tee"))
                || (prev_format.is_some_and(|fmt| fmt.eq_ignore_ascii_case("fifo"))
                    && prev_fifo_format.is_some_and(|fmt| fmt.eq_ignore_ascii_case("tee")));
            if output_spec_uses_network_protocol(arg, is_tee) {
                return true;
            }
            prev_format = None;
            prev_fifo_format = None;
        }

        i += 1;
    }

    false
}

/// Validates worker `ffmpeg` arguments against SSRF, remote/socket protocols, caller attempts
/// to widen `-protocol_whitelist` beyond [`ALLOWED_LOCAL_PROTOCOLS`], and references into
/// [`SYSTEM_DENY_ZONE_ROOTS`] (allowing registered app state dirs under `/var/lib`).
pub fn validate_worker_args<S: AsRef<str>>(args: &[S]) -> Result<(), String> {
    let empty_env: &[(&str, &str)] = &[];
    validate_worker_request(args, "", empty_env)
}

/// Validates a full worker `Start` request (`args`, `cwd`, and `env_subset`) against SSRF,
/// remote/socket protocols, disallowed `-protocol_whitelist`, and generic fail-closed deny zones
/// ([`SYSTEM_DENY_ZONE_ROOTS`], carving out registered app state dirs under `/var/lib`).
pub fn validate_worker_request<S: AsRef<str>, K: AsRef<str>, V: AsRef<str>>(
    args: &[S],
    cwd: &str,
    env_subset: &[(K, V)],
) -> Result<(), String> {
    if has_disallowed_protocol_whitelist(args) {
        return Err(
            "caller -protocol_whitelist attempts to permit non-local FFmpeg protocols".to_string(),
        );
    }
    if has_network_input(args) {
        return Err(
            "network, remote, or socket FFmpeg protocols are not permitted on transcode workers"
                .to_string(),
        );
    }
    let allowed_exceptions = worker_deny_zone_allow_exceptions();
    if let Some(reason) = first_deny_zone_violation(
        args,
        cwd,
        env_subset,
        SYSTEM_DENY_ZONE_ROOTS,
        &allowed_exceptions,
    ) {
        return Err(format!("denied filesystem zone referenced: {reason}"));
    }
    Ok(())
}

/// Enforces [`WORKER_LOCAL_PROTOCOL_WHITELIST`] on every `-i` input (or at the start when no `-i`
/// is present) so `ffmpeg` cannot follow embedded network URLs inside local playlists (e.g. `.m3u8`
/// or `.concat`).
///
/// Caller-supplied local-only `-protocol_whitelist` flags (already validated by
/// [`validate_worker_args`]) are preserved without widening them.
pub fn inject_local_protocol_whitelist<S: AsRef<str>>(args: &[S]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len() + 4);
    let mut i = 0usize;
    let mut after_double_dash = false;
    let mut input_has_whitelist = false;
    let mut saw_any_input = false;
    let mut saw_any_whitelist = false;

    while i < args.len() {
        let arg = args[i].as_ref();
        if after_double_dash {
            out.push(arg.to_string());
            i += 1;
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            out.push(arg.to_string());
            i += 1;
            continue;
        }

        if arg.starts_with("-protocol_whitelist=") {
            input_has_whitelist = true;
            saw_any_whitelist = true;
            out.push(arg.to_string());
            i += 1;
            continue;
        }
        let base_arg = base_option_name(arg);
        if base_arg == "-protocol_whitelist" {
            input_has_whitelist = true;
            saw_any_whitelist = true;
            out.push(arg.to_string());
            if let Some(val) = args.get(i + 1).map(AsRef::as_ref) {
                out.push(val.to_string());
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        if base_arg == "-i" {
            saw_any_input = true;
            if !input_has_whitelist {
                out.push("-protocol_whitelist".to_string());
                out.push(WORKER_LOCAL_PROTOCOL_WHITELIST.to_string());
            }
            out.push(arg.to_string());
            if let Some(val) = args.get(i + 1).map(AsRef::as_ref) {
                out.push(val.to_string());
                input_has_whitelist = false;
                i += 2;
                continue;
            }
            input_has_whitelist = false;
            i += 1;
            continue;
        }

        if option_takes_value(arg) {
            out.push(arg.to_string());
            if let Some(val) = args.get(i + 1).map(AsRef::as_ref) {
                out.push(val.to_string());
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        out.push(arg.to_string());
        i += 1;
    }

    if !saw_any_input && !saw_any_whitelist {
        let mut prefixed = Vec::with_capacity(out.len() + 2);
        prefixed.push("-protocol_whitelist".to_string());
        prefixed.push(WORKER_LOCAL_PROTOCOL_WHITELIST.to_string());
        prefixed.extend(out);
        return prefixed;
    }

    out
}

/// Target execution backend selected by cross-backend adaptation planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdaptedTargetBackend {
    Native,
    Vaapi,
    Qsv,
    Cpu,
}

fn find_first_and_last_input_idx<S: AsRef<str>>(args: &[S]) -> (Option<usize>, Option<usize>) {
    let mut first: Option<usize> = None;
    let mut last: Option<usize> = None;
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_ref();
        if arg == "--" {
            break;
        }
        if base_option_name(arg) == "-i" {
            if first.is_none() {
                first = Some(i);
            }
            last = Some(i);
            i += 2;
            continue;
        }
        if option_takes_value(arg) {
            i += 2;
            continue;
        }
        i += 1;
    }
    (first, last)
}

fn split_unquoted(s: &str, sep: u8) -> Vec<&str> {
    let mut parts = Vec::new();
    let bytes = s.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        match b {
            b'\\' if !in_single => escaped = true,
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            other if other == sep && !in_single && !in_double => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start <= s.len() {
        parts.push(&s[start..]);
    }
    parts
}

#[derive(Debug, Clone, Copy)]
struct DetailedFilterNode<'a> {
    raw: &'a str,
    leading_pads: &'a str,
    name: &'a str,
    instance: Option<&'a str>,
    args: Option<&'a str>,
    trailing_pads: &'a str,
}

fn parse_detailed_filter_node(node: &str) -> Option<DetailedFilterNode<'_>> {
    let raw = node.trim();
    if raw.is_empty() {
        return None;
    }

    let mut rest = raw;
    loop {
        let trimmed = rest.trim_start();
        if !trimmed.starts_with('[') {
            break;
        }
        let Some(end) = trimmed.find(']') else {
            break;
        };
        rest = &trimmed[end + 1..];
    }

    let body_offset = raw.len() - rest.len();
    let leading_pads = raw[..body_offset].trim();
    let body = raw[body_offset..].trim();
    if body.is_empty() {
        return None;
    }

    let bytes = body.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut split_eq: Option<usize> = None;
    let mut trailing_pad_start: Option<usize> = None;

    for (idx, &b) in bytes.iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        match b {
            b'\\' if !in_single => escaped = true,
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'=' if !in_single && !in_double && split_eq.is_none() => {
                split_eq = Some(idx);
                break;
            }
            b'[' if !in_single && !in_double && split_eq.is_none() => {
                trailing_pad_start = Some(idx);
                break;
            }
            _ => {}
        }
    }

    let (raw_name, args, trailing_pads) = if let Some(eq_idx) = split_eq {
        let raw_args = &body[eq_idx + 1..];
        let ab = raw_args.as_bytes();
        let mut s_q = false;
        let mut d_q = false;
        let mut esc = false;
        let mut last_unquoted_bracket = None;
        let mut closed_pad = false;
        for (idx, &b) in ab.iter().enumerate() {
            if esc {
                esc = false;
                continue;
            }
            match b {
                b'\\' if !s_q => esc = true,
                b'\'' if !d_q => s_q = !s_q,
                b'"' if !s_q => d_q = !d_q,
                b'[' if !s_q && !d_q => {
                    if last_unquoted_bracket.is_none() {
                        last_unquoted_bracket = Some(idx);
                    }
                    closed_pad = false;
                }
                b']' if !s_q && !d_q => closed_pad = last_unquoted_bracket.is_some(),
                other if !s_q && !d_q && closed_pad && !other.is_ascii_whitespace() => {
                    last_unquoted_bracket = None;
                    closed_pad = false;
                }
                _ => {}
            }
        }
        let (a_str, pads) = if let Some(idx) = last_unquoted_bracket {
            if raw_args[idx..].trim_end().ends_with(']') {
                (raw_args[..idx].trim(), raw_args[idx..].trim())
            } else {
                (raw_args.trim(), "")
            }
        } else {
            (raw_args.trim(), "")
        };
        (&body[..eq_idx], Some(a_str), pads)
    } else if let Some(pad_idx) = trailing_pad_start {
        (&body[..pad_idx], None, body[pad_idx..].trim())
    } else {
        (body, None, "")
    };

    let (name, instance) = match raw_name.split_once('@') {
        Some((n, inst)) => (n.trim(), Some(inst.trim()).filter(|s| !s.is_empty())),
        None => (raw_name.trim(), None),
    };
    if name.is_empty() {
        return None;
    }

    Some(DetailedFilterNode {
        raw,
        leading_pads,
        name,
        instance,
        args,
        trailing_pads,
    })
}

fn format_filter_node(
    leading_pads: &str,
    name: &str,
    instance: Option<&str>,
    args: Option<&str>,
    trailing_pads: &str,
) -> String {
    let mut out = String::new();
    out.push_str(leading_pads);
    out.push_str(name);
    if let Some(inst) = instance {
        out.push('@');
        out.push_str(inst);
    }
    if let Some(a) = args {
        if !a.is_empty() {
            out.push('=');
            out.push_str(a);
        }
    }
    out.push_str(trailing_pads);
    out
}

fn qsv_to_vaapi_encoder(enc: &str) -> Option<&'static str> {
    match enc.trim().to_ascii_lowercase().as_str() {
        "h264_qsv" => Some("h264_vaapi"),
        "hevc_qsv" => Some("hevc_vaapi"),
        "av1_qsv" => Some("av1_vaapi"),
        "vp9_qsv" => Some("vp9_vaapi"),
        "mjpeg_qsv" => Some("mjpeg_vaapi"),
        "mpeg2_qsv" => Some("mpeg2_vaapi"),
        _ => None,
    }
}

fn vaapi_to_qsv_encoder(enc: &str) -> Option<&'static str> {
    match enc.trim().to_ascii_lowercase().as_str() {
        "h264_vaapi" => Some("h264_qsv"),
        "hevc_vaapi" => Some("hevc_qsv"),
        _ => None,
    }
}

fn hw_to_cpu_encoder(enc: &str) -> Option<&'static str> {
    match enc.trim().to_ascii_lowercase().as_str() {
        "h264_vaapi" | "h264_qsv" | "h264_nvenc" | "h264_vulkan" | "libx264" => Some("libx264"),
        "hevc_vaapi" | "hevc_qsv" | "hevc_nvenc" | "hevc_vulkan" | "libx265" => Some("libx265"),
        _ => None,
    }
}

fn hw_decoder_to_base_codec(dec: &str) -> Option<&'static str> {
    match dec.trim().to_ascii_lowercase().as_str() {
        "h264_qsv" | "h264_cuvid" | "h264_vulkan" => Some("h264"),
        "hevc_qsv" | "hevc_cuvid" | "hevc_vulkan" => Some("hevc"),
        "av1_qsv" | "av1_cuvid" | "av1_vulkan" => Some("av1"),
        "vp9_qsv" | "vp9_cuvid" | "vp9_vulkan" => Some("vp9"),
        "vp8_qsv" | "vp8_cuvid" => Some("vp8"),
        "mpeg2_qsv" | "mpeg2_cuvid" => Some("mpeg2video"),
        "vc1_qsv" | "vc1_cuvid" => Some("vc1"),
        "mjpeg_qsv" | "mjpeg_cuvid" => Some("mjpeg"),
        _ => None,
    }
}

fn base_decoder_to_qsv(dec: &str) -> Option<&'static str> {
    match dec.trim().to_ascii_lowercase().as_str() {
        "h264" => Some("h264_qsv"),
        "hevc" => Some("hevc_qsv"),
        "vp9" => Some("vp9_qsv"),
        "av1" => Some("av1_qsv"),
        _ => None,
    }
}

fn parse_init_hw_device_name(spec: &str) -> Option<&str> {
    let head = match spec.find(':') {
        Some(colon_idx) => {
            let before = &spec[..colon_idx];
            if before.contains('@') {
                spec
            } else {
                before
            }
        }
        None => spec,
    };
    let type_and_name = head.split('@').next().unwrap_or(head);
    type_and_name
        .split_once('=')
        .map(|(_, name)| name.trim())
        .filter(|n| !n.is_empty())
}

fn format_vaapi_init_spec(
    spec: &str,
    render_node: Option<&str>,
    strip_intel_driver: bool,
    ensure_name: Option<&str>,
) -> String {
    let (head, rest_opt) = match spec.find(':') {
        Some(colon_idx) => {
            let before = &spec[..colon_idx];
            if before.contains('@') {
                (spec, None)
            } else {
                (before, Some(&spec[colon_idx + 1..]))
            }
        }
        None => (spec, None),
    };

    let head_out = if let Some(name) = ensure_name {
        if !head.contains('=') && !head.contains('@') {
            format!("{head}={name}")
        } else {
            head.to_string()
        }
    } else {
        head.to_string()
    };

    if head.contains('@') {
        return head_out;
    }

    let (device, opts): (&str, Vec<&str>) = match rest_opt {
        Some(rest) => {
            let mut parts = rest.split(',');
            let dev = parts.next().unwrap_or("");
            (dev, parts.collect())
        }
        None => ("", Vec::new()),
    };

    let new_device = match render_node {
        Some(node) if device.is_empty() || is_valid_render_node_path(device) => node,
        _ => device,
    };

    let kept_opts: Vec<&str> = opts
        .into_iter()
        .filter(|opt| {
            let t = opt.trim();
            if t.is_empty() {
                return false;
            }
            if strip_intel_driver {
                let key_lower = t
                    .split_once('=')
                    .map(|(k, _)| k.trim().to_ascii_lowercase());
                if t.eq_ignore_ascii_case("driver=ihd")
                    || t.eq_ignore_ascii_case("driver=i965")
                    || matches!(key_lower.as_deref(), Some("kernel_driver" | "vendor_id"))
                {
                    return false;
                }
            }
            true
        })
        .collect();

    if new_device.is_empty() && kept_opts.is_empty() {
        head_out
    } else if kept_opts.is_empty() {
        format!("{head_out}:{new_device}")
    } else {
        format!("{head_out}:{new_device},{}", kept_opts.join(","))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FormatRewriteMode {
    QsvToVaapi,
    VaapiToQsv,
    StripHw,
}

enum FormatRewriteOutcome {
    Unchanged,
    Rewritten(String),
    DropNode,
}

fn rewrite_format_filter_args(args: &str, mode: FormatRewriteMode) -> FormatRewriteOutcome {
    let parts = split_filter_args(args);
    if parts.is_empty() {
        return FormatRewriteOutcome::Unchanged;
    }

    let mut out_parts: Vec<String> = Vec::with_capacity(parts.len());
    let mut changed = false;

    for (idx, part) in parts.iter().enumerate() {
        let trimmed = part.trim();
        let (prefix, pix_list) = if let Some(rest) = trimmed.strip_prefix("pix_fmts=") {
            ("pix_fmts=", rest)
        } else if idx == 0 && !trimmed.contains('=') {
            ("", trimmed)
        } else {
            out_parts.push((*part).to_string());
            continue;
        };

        let mut kept = Vec::new();
        for tok in pix_list.split('|') {
            let t = tok.trim();
            match mode {
                FormatRewriteMode::QsvToVaapi => {
                    if t.eq_ignore_ascii_case("qsv") {
                        kept.push("vaapi");
                        changed = true;
                    } else if !t.is_empty() {
                        kept.push(t);
                    }
                }
                FormatRewriteMode::VaapiToQsv => {
                    if t.eq_ignore_ascii_case("vaapi") {
                        kept.push("qsv");
                        changed = true;
                    } else if !t.is_empty() {
                        kept.push(t);
                    }
                }
                FormatRewriteMode::StripHw => {
                    if parse_hwaccel_name(t).is_some() {
                        changed = true;
                    } else if !t.is_empty() {
                        kept.push(t);
                    }
                }
            }
        }

        if kept.is_empty() {
            return FormatRewriteOutcome::DropNode;
        }
        out_parts.push(format!("{prefix}{}", kept.join("|")));
    }

    if changed {
        FormatRewriteOutcome::Rewritten(out_parts.join(":"))
    } else {
        FormatRewriteOutcome::Unchanged
    }
}

fn rewrite_hwmap_derive_device(
    args: &str,
    from_hw: &str,
    to_hw: &str,
    reject_non_target_gpu: bool,
) -> Result<Option<String>, String> {
    let parts = split_filter_args(args);
    let mut out = Vec::with_capacity(parts.len());
    let mut changed = false;

    for part in parts {
        if let Some((k, v)) = part.split_once('=') {
            if k.trim().eq_ignore_ascii_case("derive_device") {
                let val_lower = v.trim().to_ascii_lowercase();
                if val_lower == from_hw {
                    out.push(format!("{}={to_hw}", k.trim()));
                    changed = true;
                    continue;
                } else if reject_non_target_gpu
                    && matches!(
                        val_lower.as_str(),
                        "opencl" | "vulkan" | "cuda" | "cuvid" | "nvdec"
                    )
                {
                    return Err(format!(
                        "cannot adapt hwmap derive_device={val_lower} to {to_hw}"
                    ));
                }
            }
        }
        out.push(part.to_string());
    }

    if changed {
        Ok(Some(out.join(":")))
    } else {
        Ok(None)
    }
}

fn format_alpha_byte_as_unit_float(alpha: u8) -> String {
    if alpha == 0 {
        return "0".to_string();
    }
    if alpha == 255 {
        return "1".to_string();
    }
    let formatted = format!("{:.6}", f64::from(alpha) / 255.0);
    formatted
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_string()
}

fn translate_overlay_qsv_to_vaapi_args(args: Option<&str>) -> Result<Option<String>, String> {
    let Some(a) = args.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let mut out = Vec::new();
    for part in split_filter_args(a) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((k, v)) = trimmed.split_once('=') else {
            return Err(format!(
                "unsupported positional overlay_qsv argument '{trimmed}' for VA-API adaptation"
            ));
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        match key.as_str() {
            "x" | "y" | "w" | "h" | "eof_action" | "shortest" | "repeatlast" | "ts_sync_mode" => {
                if val.is_empty() {
                    return Err(format!(
                        "empty overlay_qsv option '{key}' for VA-API adaptation"
                    ));
                }
                out.push(format!("{key}={val}"));
            }
            "alpha" => {
                let byte_val = val.parse::<u8>().map_err(|_| {
                    format!(
                        "invalid overlay_qsv alpha value '{val}' (expected integer 0..=255) for VA-API adaptation"
                    )
                })?;
                out.push(format!(
                    "alpha={}",
                    format_alpha_byte_as_unit_float(byte_val)
                ));
            }
            _ => {
                return Err(format!(
                    "unsupported overlay_qsv option '{key}' for VA-API adaptation"
                ));
            }
        }
    }
    if out.is_empty() {
        Ok(None)
    } else {
        Ok(Some(out.join(":")))
    }
}

fn translate_deinterlace_qsv_to_vaapi_args(args: Option<&str>) -> Result<Option<String>, String> {
    let Some(a) = args.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let mut out = Vec::new();
    for part in split_filter_args(a) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((k, v)) = trimmed.split_once('=') else {
            return Err(format!(
                "unsupported positional deinterlace_qsv argument '{trimmed}' for VA-API adaptation"
            ));
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        match key.as_str() {
            "mode" => match val.to_ascii_lowercase().as_str() {
                "bob" | "1" => out.push("mode=bob".to_string()),
                "advanced" | "2" => out.push("mode=motion_adaptive".to_string()),
                _ => {
                    return Err(format!(
                        "unsupported deinterlace_qsv mode '{val}' for VA-API adaptation"
                    ));
                }
            },
            "async_depth" => {}
            _ => {
                return Err(format!(
                    "unsupported deinterlace_qsv option '{key}' for VA-API adaptation"
                ));
            }
        }
    }
    if out.is_empty() {
        Ok(None)
    } else {
        Ok(Some(out.join(":")))
    }
}

fn translate_deinterlace_vaapi_to_qsv_args(args: Option<&str>) -> Result<Option<String>, String> {
    let Some(a) = args.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let mut out = Vec::new();
    for part in split_filter_args(a) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((k, v)) = trimmed.split_once('=') else {
            return Err(format!(
                "unsupported positional deinterlace_vaapi argument '{trimmed}' for QSV adaptation"
            ));
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        match key.as_str() {
            "mode" => match val.to_ascii_lowercase().as_str() {
                "bob" | "1" => out.push("mode=bob".to_string()),
                "default" | "0" | "motion_adaptive" | "3" | "motion_compensated" | "4" => {
                    out.push("mode=advanced".to_string())
                }
                _ => {
                    return Err(format!(
                        "unsupported deinterlace_vaapi mode '{val}' for QSV adaptation"
                    ));
                }
            },
            "rate" => match val.to_ascii_lowercase().as_str() {
                "frame" | "1" => {}
                _ => {
                    return Err(format!(
                        "unsupported deinterlace_vaapi rate '{val}' for QSV adaptation"
                    ));
                }
            },
            "auto" => match val.to_ascii_lowercase().as_str() {
                "0" | "false" | "no" | "off" => {}
                _ => {
                    return Err(format!(
                        "unsupported deinterlace_vaapi auto '{val}' for QSV adaptation"
                    ));
                }
            },
            _ => {
                return Err(format!(
                    "unsupported deinterlace_vaapi option '{key}' for QSV adaptation"
                ));
            }
        }
    }
    if out.is_empty() {
        Ok(None)
    } else {
        Ok(Some(out.join(":")))
    }
}

fn is_forward_hwmap_derive_qsv(args: &str) -> bool {
    let mut derives_qsv = false;
    let mut is_reverse = false;
    for part in split_filter_args(args) {
        if let Some((k, v)) = part.split_once('=') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("derive_device") && val.eq_ignore_ascii_case("qsv") {
                derives_qsv = true;
            } else if key.eq_ignore_ascii_case("reverse")
                && matches!(val.to_ascii_lowercase().as_str(), "1" | "true" | "yes")
            {
                is_reverse = true;
            }
        }
    }
    derives_qsv && !is_reverse
}

fn translate_filtergraph_qsv_to_vaapi(graph: &str) -> Result<String, String> {
    let chains = split_unquoted(graph, b';');
    let mut out_chains = Vec::with_capacity(chains.len());

    for chain in chains {
        let raw_nodes = split_unquoted(chain, b',');
        let mut out_nodes: Vec<String> = Vec::with_capacity(raw_nodes.len());
        let mut pending_leading = String::new();
        let mut pending_trailing = String::new();

        let push_formatted = |out_nodes: &mut Vec<String>,
                              pending_leading: &mut String,
                              pending_trailing: &mut String,
                              rendered: String| {
            let mut full = String::new();
            if !pending_leading.is_empty() {
                full.push_str(pending_leading);
                pending_leading.clear();
            }
            full.push_str(&rendered);
            if !pending_trailing.is_empty() {
                full.push_str(pending_trailing);
                pending_trailing.clear();
            }
            out_nodes.push(full);
        };

        for raw_node in raw_nodes {
            let Some(node) = parse_detailed_filter_node(raw_node) else {
                if !raw_node.trim().is_empty() {
                    push_formatted(
                        &mut out_nodes,
                        &mut pending_leading,
                        &mut pending_trailing,
                        raw_node.trim().to_string(),
                    );
                }
                continue;
            };
            let lower = node.name.to_ascii_lowercase();

            match lower.as_str() {
                "vpp_qsv" => {
                    let mut scale_args = Vec::new();
                    let mut fps_val: Option<String> = None;
                    if let Some(a) = node.args {
                        if !a.is_empty() {
                            for part in split_filter_args(a) {
                                let trimmed = part.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                let Some((k, v)) = trimmed.split_once('=') else {
                                    return Err(format!(
                                        "unsupported positional vpp_qsv argument '{trimmed}'"
                                    ));
                                };
                                let key = k.trim().to_ascii_lowercase();
                                let val = v.trim();
                                match key.as_str() {
                                    "w" | "width" => scale_args.push(format!("w={val}")),
                                    "h" | "height" => scale_args.push(format!("h={val}")),
                                    "format" => {
                                        if !val.eq_ignore_ascii_case("same") {
                                            scale_args.push(format!("format={val}"));
                                        }
                                    }
                                    "extra_hw_frames" => {
                                        scale_args.push(format!("extra_hw_frames={val}"));
                                    }
                                    "framerate" => {
                                        fps_val = Some(val.to_string());
                                    }
                                    "async_depth" => {}
                                    _ => {
                                        return Err(format!(
                                            "unsupported vpp_qsv option '{key}' for VA-API adaptation"
                                        ));
                                    }
                                }
                            }
                        }
                    }

                    if let Some(fps) = fps_val {
                        if scale_args.is_empty() {
                            push_formatted(
                                &mut out_nodes,
                                &mut pending_leading,
                                &mut pending_trailing,
                                format_filter_node(
                                    node.leading_pads,
                                    "fps",
                                    node.instance,
                                    Some(&fps),
                                    node.trailing_pads,
                                ),
                            );
                        } else {
                            push_formatted(
                                &mut out_nodes,
                                &mut pending_leading,
                                &mut pending_trailing,
                                format_filter_node(
                                    node.leading_pads,
                                    "scale_vaapi",
                                    node.instance,
                                    Some(&scale_args.join(":")),
                                    "",
                                ),
                            );
                            push_formatted(
                                &mut out_nodes,
                                &mut pending_leading,
                                &mut pending_trailing,
                                format_filter_node("", "fps", None, Some(&fps), node.trailing_pads),
                            );
                        }
                    } else {
                        let joined = scale_args.join(":");
                        let args_ref = if joined.is_empty() {
                            None
                        } else {
                            Some(joined.as_str())
                        };
                        push_formatted(
                            &mut out_nodes,
                            &mut pending_leading,
                            &mut pending_trailing,
                            format_filter_node(
                                node.leading_pads,
                                "scale_vaapi",
                                node.instance,
                                args_ref,
                                node.trailing_pads,
                            ),
                        );
                    }
                }
                "scale_qsv" => {
                    let mut scale_args = Vec::new();
                    if let Some(a) = node.args {
                        if !a.is_empty() {
                            for (idx, part) in split_filter_args(a).into_iter().enumerate() {
                                let trimmed = part.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                if let Some((k, v)) = trimmed.split_once('=') {
                                    let key = k.trim().to_ascii_lowercase();
                                    let val = v.trim();
                                    match key.as_str() {
                                        "w" | "width" => scale_args.push(format!("w={val}")),
                                        "h" | "height" => scale_args.push(format!("h={val}")),
                                        "format" => {
                                            if !val.eq_ignore_ascii_case("same") {
                                                scale_args.push(format!("format={val}"));
                                            }
                                        }
                                        "extra_hw_frames" => {
                                            scale_args.push(format!("extra_hw_frames={val}"));
                                        }
                                        "async_depth" | "mode" => {}
                                        _ => {
                                            return Err(format!(
                                                "unsupported scale_qsv option '{key}' for VA-API adaptation"
                                            ));
                                        }
                                    }
                                } else if idx == 0 {
                                    scale_args.push(format!("w={trimmed}"));
                                } else if idx == 1 {
                                    scale_args.push(format!("h={trimmed}"));
                                } else {
                                    return Err(format!(
                                        "unsupported positional scale_qsv argument '{trimmed}'"
                                    ));
                                }
                            }
                        }
                    }
                    let joined = scale_args.join(":");
                    let args_ref = if joined.is_empty() {
                        None
                    } else {
                        Some(joined.as_str())
                    };
                    push_formatted(
                        &mut out_nodes,
                        &mut pending_leading,
                        &mut pending_trailing,
                        format_filter_node(
                            node.leading_pads,
                            "scale_vaapi",
                            node.instance,
                            args_ref,
                            node.trailing_pads,
                        ),
                    );
                }
                "overlay_qsv" => {
                    let translated = translate_overlay_qsv_to_vaapi_args(node.args)?;
                    push_formatted(
                        &mut out_nodes,
                        &mut pending_leading,
                        &mut pending_trailing,
                        format_filter_node(
                            node.leading_pads,
                            "overlay_vaapi",
                            node.instance,
                            translated.as_deref(),
                            node.trailing_pads,
                        ),
                    );
                }
                "deinterlace_qsv" => {
                    let translated = translate_deinterlace_qsv_to_vaapi_args(node.args)?;
                    push_formatted(
                        &mut out_nodes,
                        &mut pending_leading,
                        &mut pending_trailing,
                        format_filter_node(
                            node.leading_pads,
                            "deinterlace_vaapi",
                            node.instance,
                            translated.as_deref(),
                            node.trailing_pads,
                        ),
                    );
                }
                "hwmap" | "hwupload" => {
                    if let Some(a) = node.args {
                        // Forward `hwmap=derive_device=qsv[:mode=read+write]` (without `reverse=1`)
                        // maps already-VAAPI surfaces onto QSV (used by Silo's VAAPI->QSV pipeline).
                        // When adapting to VA-API, drop that redundant node while preserving pads.
                        if lower == "hwmap" && is_forward_hwmap_derive_qsv(a) {
                            if !node.leading_pads.is_empty() {
                                pending_leading.push_str(node.leading_pads);
                            }
                            if !node.trailing_pads.is_empty() {
                                if let Some(last) = out_nodes.last_mut() {
                                    last.push_str(node.trailing_pads);
                                } else {
                                    pending_trailing.push_str(node.trailing_pads);
                                }
                            }
                            continue;
                        }
                        if let Some(rewritten) =
                            rewrite_hwmap_derive_device(a, "qsv", "vaapi", false)?
                        {
                            push_formatted(
                                &mut out_nodes,
                                &mut pending_leading,
                                &mut pending_trailing,
                                format_filter_node(
                                    node.leading_pads,
                                    node.name,
                                    node.instance,
                                    Some(&rewritten),
                                    node.trailing_pads,
                                ),
                            );
                            continue;
                        }
                    }
                    push_formatted(
                        &mut out_nodes,
                        &mut pending_leading,
                        &mut pending_trailing,
                        node.raw.to_string(),
                    );
                }
                "format" => {
                    if let Some(a) = node.args {
                        match rewrite_format_filter_args(a, FormatRewriteMode::QsvToVaapi) {
                            FormatRewriteOutcome::Rewritten(rewritten) => {
                                push_formatted(
                                    &mut out_nodes,
                                    &mut pending_leading,
                                    &mut pending_trailing,
                                    format_filter_node(
                                        node.leading_pads,
                                        node.name,
                                        node.instance,
                                        Some(&rewritten),
                                        node.trailing_pads,
                                    ),
                                );
                                continue;
                            }
                            FormatRewriteOutcome::Unchanged | FormatRewriteOutcome::DropNode => {}
                        }
                    }
                    push_formatted(
                        &mut out_nodes,
                        &mut pending_leading,
                        &mut pending_trailing,
                        node.raw.to_string(),
                    );
                }
                other if other.ends_with("_qsv") => {
                    return Err(format!(
                        "unsupported QSV filter '{}' for VA-API adaptation",
                        node.name
                    ));
                }
                _ => push_formatted(
                    &mut out_nodes,
                    &mut pending_leading,
                    &mut pending_trailing,
                    node.raw.to_string(),
                ),
            }
        }

        if !pending_leading.is_empty() || !pending_trailing.is_empty() {
            if let Some(last) = out_nodes.last_mut() {
                if !pending_leading.is_empty() {
                    let prefix = std::mem::take(&mut pending_leading);
                    *last = format!("{prefix}{last}");
                }
                if !pending_trailing.is_empty() {
                    last.push_str(&pending_trailing);
                }
            } else {
                out_nodes.push(format!("{pending_leading}null{pending_trailing}"));
            }
        }

        out_chains.push(out_nodes.join(","));
    }

    Ok(out_chains.join(";"))
}

fn translate_filtergraph_vaapi_to_qsv(graph: &str) -> Result<String, String> {
    let chains = split_unquoted(graph, b';');
    let mut out_chains = Vec::with_capacity(chains.len());

    for chain in chains {
        let raw_nodes = split_unquoted(chain, b',');
        let mut out_nodes = Vec::with_capacity(raw_nodes.len());

        for raw_node in raw_nodes {
            let Some(node) = parse_detailed_filter_node(raw_node) else {
                if !raw_node.trim().is_empty() {
                    out_nodes.push(raw_node.trim().to_string());
                }
                continue;
            };
            let lower = node.name.to_ascii_lowercase();

            match lower.as_str() {
                "scale_vaapi" => {
                    let mut scale_args = Vec::new();
                    if let Some(a) = node.args {
                        if !a.is_empty() {
                            for (idx, part) in split_filter_args(a).into_iter().enumerate() {
                                let trimmed = part.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                if let Some((k, v)) = trimmed.split_once('=') {
                                    let key = k.trim().to_ascii_lowercase();
                                    let val = v.trim();
                                    match key.as_str() {
                                        "w" | "width" => scale_args.push(format!("w={val}")),
                                        "h" | "height" => scale_args.push(format!("h={val}")),
                                        "format" => scale_args.push(format!("format={val}")),
                                        "extra_hw_frames" => {
                                            scale_args.push(format!("extra_hw_frames={val}"));
                                        }
                                        _ => {
                                            return Err(format!(
                                                "unsupported scale_vaapi option '{key}' for QSV adaptation"
                                            ));
                                        }
                                    }
                                } else if idx == 0 {
                                    scale_args.push(format!("w={trimmed}"));
                                } else if idx == 1 {
                                    scale_args.push(format!("h={trimmed}"));
                                } else {
                                    return Err(format!(
                                        "unsupported positional scale_vaapi argument '{trimmed}'"
                                    ));
                                }
                            }
                        }
                    }
                    let joined = scale_args.join(":");
                    let args_ref = if joined.is_empty() {
                        None
                    } else {
                        Some(joined.as_str())
                    };
                    out_nodes.push(format_filter_node(
                        node.leading_pads,
                        "scale_qsv",
                        node.instance,
                        args_ref,
                        node.trailing_pads,
                    ));
                }
                "deinterlace_vaapi" => {
                    let translated = translate_deinterlace_vaapi_to_qsv_args(node.args)?;
                    out_nodes.push(format_filter_node(
                        node.leading_pads,
                        "deinterlace_qsv",
                        node.instance,
                        translated.as_deref(),
                        node.trailing_pads,
                    ));
                }
                "hwmap" | "hwupload" => {
                    if let Some(a) = node.args {
                        if let Some(rewritten) =
                            rewrite_hwmap_derive_device(a, "vaapi", "qsv", true)?
                        {
                            out_nodes.push(format_filter_node(
                                node.leading_pads,
                                node.name,
                                node.instance,
                                Some(&rewritten),
                                node.trailing_pads,
                            ));
                            continue;
                        }
                    }
                    out_nodes.push(node.raw.to_string());
                }
                "format" => {
                    if let Some(a) = node.args {
                        match rewrite_format_filter_args(a, FormatRewriteMode::VaapiToQsv) {
                            FormatRewriteOutcome::Rewritten(rewritten) => {
                                out_nodes.push(format_filter_node(
                                    node.leading_pads,
                                    node.name,
                                    node.instance,
                                    Some(&rewritten),
                                    node.trailing_pads,
                                ));
                                continue;
                            }
                            FormatRewriteOutcome::Unchanged | FormatRewriteOutcome::DropNode => {}
                        }
                    }
                    out_nodes.push(node.raw.to_string());
                }
                "tonemap_vaapi" | "libplacebo" => {
                    return Err(format!(
                        "cannot adapt filter '{}' from VA-API to QSV",
                        node.name
                    ));
                }
                other
                    if other.ends_with("_vaapi")
                        || other.ends_with("_opencl")
                        || other.ends_with("_vulkan")
                        || other.ends_with("_cuda")
                        || other.ends_with("_cuvid")
                        || other.ends_with("_npp") =>
                {
                    return Err(format!(
                        "unsupported filter '{}' for VA-API to QSV adaptation",
                        node.name
                    ));
                }
                _ => out_nodes.push(node.raw.to_string()),
            }
        }

        out_chains.push(out_nodes.join(","));
    }

    Ok(out_chains.join(";"))
}

fn translate_filtergraph_hw_to_cpu(graph: &str) -> Result<String, String> {
    let chains = split_unquoted(graph, b';');
    let mut out_chains = Vec::with_capacity(chains.len());

    for chain in chains {
        let raw_nodes = split_unquoted(chain, b',');
        let mut out_nodes: Vec<String> = Vec::with_capacity(raw_nodes.len());
        let mut pending_leading = String::new();
        let mut pending_trailing = String::new();
        let mut stripped_hw_format = false;
        let mut has_cpu_format = false;

        let push_node = |out_nodes: &mut Vec<String>,
                         pending_leading: &mut String,
                         pending_trailing: &mut String,
                         leading: &str,
                         body: &str,
                         trailing: &str| {
            let mut full = String::new();
            if !pending_leading.is_empty() {
                full.push_str(pending_leading);
                pending_leading.clear();
            }
            full.push_str(leading);
            full.push_str(body);
            full.push_str(trailing);
            if !pending_trailing.is_empty() {
                full.push_str(pending_trailing);
                pending_trailing.clear();
            }
            out_nodes.push(full);
        };

        for raw_node in raw_nodes {
            let Some(node) = parse_detailed_filter_node(raw_node) else {
                continue;
            };
            let lower = node.name.to_ascii_lowercase();

            match lower.as_str() {
                "tonemap_opencl" | "tonemap_vaapi" | "libplacebo" | "overlay_vaapi"
                | "overlay_qsv" | "overlay_cuda" | "overlay_opencl" => {
                    return Err(format!(
                        "cannot adapt GPU-only filter '{}' to CPU",
                        node.name
                    ));
                }
                // `hwupload_vaapi` is the jellyfin-ffmpeg upload Jellyfin appends when it decodes in
                // software but encodes with VA-API (hardware decoding disabled); like `hwupload`,
                // it only moves frames to the GPU, so CPU adaptation drops it.
                "hwupload" | "hwupload_cuda" | "hwupload_vaapi" | "hwdownload" | "hwmap" => {
                    stripped_hw_format = true;
                    if !node.leading_pads.is_empty() {
                        pending_leading.push_str(node.leading_pads);
                    }
                    if !node.trailing_pads.is_empty() {
                        if let Some(last) = out_nodes.last_mut() {
                            last.push_str(node.trailing_pads);
                        } else {
                            pending_trailing.push_str(node.trailing_pads);
                        }
                    }
                }
                "scale_vaapi" | "scale_qsv" | "vpp_qsv" | "scale_cuda" => {
                    let mut scale_args = Vec::new();
                    let mut saw_format = false;
                    let mut fps_val: Option<String> = None;

                    if let Some(a) = node.args {
                        if !a.is_empty() {
                            for (idx, part) in split_filter_args(a).into_iter().enumerate() {
                                let trimmed = part.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                if let Some((k, v)) = trimmed.split_once('=') {
                                    let key = k.trim().to_ascii_lowercase();
                                    let val = v.trim();
                                    match key.as_str() {
                                        "w" | "width" => scale_args.push(format!("w={val}")),
                                        "h" | "height" => scale_args.push(format!("h={val}")),
                                        "format" => {
                                            if !val.eq_ignore_ascii_case("same") {
                                                saw_format = true;
                                            }
                                        }
                                        "force_original_aspect_ratio" | "force_divisible_by" => {
                                            scale_args.push(format!("{key}={val}"));
                                        }
                                        "framerate" if lower == "vpp_qsv" => {
                                            fps_val = Some(val.to_string());
                                        }
                                        "extra_hw_frames" | "async_depth" | "mode"
                                        | "scale_mode" | "reset_sar" => {}
                                        _ if lower == "vpp_qsv" => {
                                            return Err(format!(
                                                "unsupported vpp_qsv option '{key}' for CPU adaptation"
                                            ));
                                        }
                                        _ => {}
                                    }
                                } else if lower != "vpp_qsv" && idx == 0 {
                                    scale_args.push(format!("w={trimmed}"));
                                } else if lower != "vpp_qsv" && idx == 1 {
                                    scale_args.push(format!("h={trimmed}"));
                                } else if lower == "vpp_qsv" {
                                    return Err(format!(
                                        "unsupported positional vpp_qsv argument '{trimmed}'"
                                    ));
                                }
                            }
                        }
                    }

                    let mut generated: Vec<String> = Vec::new();
                    if !scale_args.is_empty() {
                        generated.push(format!("scale={}", scale_args.join(":")));
                    }
                    if let Some(fps) = fps_val {
                        generated.push(format!("fps={fps}"));
                    }
                    if saw_format {
                        generated.push("format=yuv420p".to_string());
                        has_cpu_format = true;
                    }
                    if generated.is_empty() {
                        stripped_hw_format = true;
                        if !node.leading_pads.is_empty() {
                            pending_leading.push_str(node.leading_pads);
                        }
                        if !node.trailing_pads.is_empty() {
                            if let Some(last) = out_nodes.last_mut() {
                                last.push_str(node.trailing_pads);
                            } else {
                                pending_trailing.push_str(node.trailing_pads);
                            }
                        }
                    } else {
                        let last_idx = generated.len() - 1;
                        for (g_idx, body) in generated.into_iter().enumerate() {
                            let lead = if g_idx == 0 { node.leading_pads } else { "" };
                            let trail = if g_idx == last_idx {
                                node.trailing_pads
                            } else {
                                ""
                            };
                            push_node(
                                &mut out_nodes,
                                &mut pending_leading,
                                &mut pending_trailing,
                                lead,
                                &body,
                                trail,
                            );
                        }
                    }
                }
                "format" => {
                    if let Some(a) = node.args {
                        match rewrite_format_filter_args(a, FormatRewriteMode::StripHw) {
                            FormatRewriteOutcome::DropNode => {
                                stripped_hw_format = true;
                                if !node.leading_pads.is_empty() {
                                    pending_leading.push_str(node.leading_pads);
                                }
                                if !node.trailing_pads.is_empty() {
                                    if let Some(last) = out_nodes.last_mut() {
                                        last.push_str(node.trailing_pads);
                                    } else {
                                        pending_trailing.push_str(node.trailing_pads);
                                    }
                                }
                            }
                            FormatRewriteOutcome::Rewritten(rewritten) => {
                                stripped_hw_format = true;
                                has_cpu_format = true;
                                let body = format_filter_node(
                                    "",
                                    node.name,
                                    node.instance,
                                    Some(&rewritten),
                                    "",
                                );
                                push_node(
                                    &mut out_nodes,
                                    &mut pending_leading,
                                    &mut pending_trailing,
                                    node.leading_pads,
                                    &body,
                                    node.trailing_pads,
                                );
                            }
                            FormatRewriteOutcome::Unchanged => {
                                has_cpu_format = true;
                                let body =
                                    format_filter_node("", node.name, node.instance, node.args, "");
                                push_node(
                                    &mut out_nodes,
                                    &mut pending_leading,
                                    &mut pending_trailing,
                                    node.leading_pads,
                                    &body,
                                    node.trailing_pads,
                                );
                            }
                        }
                    } else {
                        out_nodes.push(node.raw.to_string());
                    }
                }
                other
                    if other.ends_with("_vaapi")
                        || other.ends_with("_qsv")
                        || other.ends_with("_cuda")
                        || other.ends_with("_cuvid")
                        || other.ends_with("_opencl")
                        || other.ends_with("_vulkan")
                        || other.ends_with("_npp") =>
                {
                    return Err(format!(
                        "cannot adapt hardware filter '{}' to CPU",
                        node.name
                    ));
                }
                _ => {
                    let body = format_filter_node("", node.name, node.instance, node.args, "");
                    push_node(
                        &mut out_nodes,
                        &mut pending_leading,
                        &mut pending_trailing,
                        node.leading_pads,
                        &body,
                        node.trailing_pads,
                    );
                }
            }
        }

        if stripped_hw_format && !has_cpu_format {
            push_node(
                &mut out_nodes,
                &mut pending_leading,
                &mut pending_trailing,
                "",
                "format=yuv420p",
                "",
            );
        } else if !pending_trailing.is_empty() {
            if let Some(last) = out_nodes.last_mut() {
                last.push_str(&pending_trailing);
            }
        }

        if !out_nodes.is_empty() {
            out_chains.push(out_nodes.join(","));
        }
    }

    Ok(out_chains.join(";"))
}

fn is_qsv_only_flag_to_strip(flag: &str) -> bool {
    matches!(
        base_option_name(flag),
        "-preset"
            | "-forced_idr"
            | "-look_ahead"
            | "-look_ahead_depth"
            | "-async_depth"
            | "-low_power"
            | "-extbrc"
            | "-mbbrc"
            | "-b_strategy"
            | "-adaptive_i"
            | "-adaptive_b"
    )
}

fn is_cpu_stripped_hw_flag(flag: &str) -> bool {
    let base = base_option_name(flag);
    is_hwaccel_flag(flag)
        || is_hwaccel_device_flag(flag)
        || is_hwaccel_output_format_flag(flag)
        || base.starts_with("-hwaccel_")
        || matches!(
            base,
            "-init_hw_device"
                | "-filter_hw_device"
                | "-vaapi_device"
                | "-qsv_device"
                | "-extra_hw_frames"
                | "-rc_mode"
                | "-low_power"
                | "-async_depth"
                | "-look_ahead"
                | "-look_ahead_depth"
                | "-global_quality"
                | "-compression_level"
                | "-qp"
                | "-b_strategy"
                | "-extbrc"
                | "-mbbrc"
                | "-adaptive_i"
                | "-adaptive_b"
                | "-rc"
                | "-rc-lookahead"
                | "-forced_idr"
                | "-spatial-aq"
                | "-temporal-aq"
                | "-b_ref_mode"
                | "-cq"
        )
}

pub(crate) fn is_valid_x264_preset(val: &str) -> bool {
    matches!(
        val.trim().to_ascii_lowercase().as_str(),
        "ultrafast"
            | "superfast"
            | "veryfast"
            | "faster"
            | "fast"
            | "medium"
            | "slow"
            | "slower"
            | "veryslow"
            | "placebo"
    )
}

fn can_adapt_qsv_to_vaapi<S: AsRef<str>>(args: &[S], cap: &Capability) -> bool {
    let is_qsv = cap.hwaccel == Some(HwAccel::Qsv) || cap.required_hwaccels.contains(&HwAccel::Qsv);
    if !is_qsv || cap.required_hwaccels.contains(&HwAccel::Cuda) || cap.requires_vulkan_video {
        return false;
    }
    if let Some(enc) = cap.required_encoder() {
        let lower = enc.to_ascii_lowercase();
        if lower.ends_with("_qsv") && qsv_to_vaapi_encoder(&lower).is_none() {
            return false;
        }
        if lower.ends_with("_nvenc") {
            return false;
        }
    }
    adapt_args_for_backend(
        args,
        AdaptedTargetBackend::Vaapi,
        Some("/dev/dri/renderD128"),
    )
    .is_ok()
}

fn can_adapt_vaapi_to_qsv<S: AsRef<str>>(args: &[S], cap: &Capability) -> bool {
    if cap.hwaccel != Some(HwAccel::Vaapi) || cap.requires_vaapi_tonemap {
        return false;
    }
    if cap.required_hwaccels.iter().any(|hw| {
        matches!(
            hw,
            HwAccel::OpenCl | HwAccel::Vulkan | HwAccel::Cuda | HwAccel::Qsv
        )
    }) {
        return false;
    }
    let Some(enc) = cap.required_encoder() else {
        return false;
    };
    if vaapi_to_qsv_encoder(enc).is_none() {
        return false;
    }
    adapt_args_for_backend(args, AdaptedTargetBackend::Qsv, Some("/dev/dri/renderD128")).is_ok()
}

fn can_adapt_hw_to_cpu<S: AsRef<str>>(args: &[S], cap: &Capability) -> bool {
    if !cap.requires_hardware() {
        return false;
    }
    let Some(enc) = cap.required_encoder() else {
        return false;
    };
    if hw_to_cpu_encoder(enc).is_none() {
        return false;
    }
    adapt_args_for_backend(args, AdaptedTargetBackend::Cpu, None).is_ok()
}

fn encoder_in_list(enc: &str, worker_encoders: &[String]) -> bool {
    worker_encoders.iter().any(|e| e.eq_ignore_ascii_case(enc))
}

fn hw_decoder_supported_on_worker(cap: &Capability, worker_hw_decoders: &[String]) -> bool {
    if worker_hw_decoders.is_empty() {
        return true;
    }
    match cap.required_hw_decoder() {
        Some(req_dec) => worker_hw_decoders
            .iter()
            .any(|d| d.eq_ignore_ascii_case(req_dec)),
        None => true,
    }
}

fn worker_has_intel_node(nodes: &[af_hardware::RenderNode]) -> bool {
    nodes.iter().any(|n| {
        n.vendor_id
            .as_deref()
            .is_some_and(|v| v.trim().eq_ignore_ascii_case(PCI_VENDOR_INTEL))
    })
}

fn worker_has_vaapi_node(nodes: &[af_hardware::RenderNode], requires_vaapi_tonemap: bool) -> bool {
    nodes.iter().any(|n| {
        let vendor = n
            .vendor_id
            .as_deref()
            .map(|v| v.trim().to_ascii_lowercase())
            .filter(|v| !v.is_empty());
        match vendor.as_deref() {
            Some(PCI_VENDOR_INTEL) | None => true,
            Some(PCI_VENDOR_AMD) => !requires_vaapi_tonemap,
            _ => false,
        }
    })
}

/// Separated Vulkan Compute and Vulkan Video worker capability view consumed by
/// [`plan_backend_adaptation_with_vulkan`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkerVulkanCapabilities<'a> {
    pub vulkan_compute: Option<bool>,
    pub vulkan_video: Option<bool>,
    pub vulkan_video_decode_codecs: &'a [String],
    pub vulkan_video_encode_codecs: &'a [String],
}

fn vulkan_video_codec_for_encoder(enc: &str) -> Option<&'static str> {
    let lower = enc.trim().to_ascii_lowercase();
    match lower.strip_suffix("_vulkan")? {
        "h264" => Some("h264"),
        "hevc" => Some("hevc"),
        "av1" => Some("av1"),
        _ => None,
    }
}

/// Plans whether a worker with `mode`, `worker_encoders`, `worker_hw_decoders`, `worker_nodes`,
/// and separated Vulkan Compute / Vulkan Video capabilities (`vulkan`) can execute `args` natively
/// or by adapting to another backend (`Vaapi`, `Qsv`, or `Cpu`).
pub fn plan_backend_adaptation_with_vulkan<S: AsRef<str>>(
    args: &[S],
    cap: &Capability,
    mode: BackendAdaptMode,
    worker_encoders: &[String],
    worker_hw_decoders: &[String],
    worker_nodes: &[af_hardware::RenderNode],
    vulkan: &WorkerVulkanCapabilities<'_>,
) -> Option<AdaptedTargetBackend> {
    let native_encoder_ok = cap
        .required_encoder()
        .is_none_or(|enc| encoder_in_list(enc, worker_encoders));
    let native_node_ok = if cap.requires_hardware() {
        select_render_node(cap, worker_nodes).is_some()
    } else {
        true
    };
    let native_vulkan_compute_ok =
        !cap.requires_vulkan_compute || vulkan.vulkan_compute != Some(false);
    let native_vulkan_video_ok = if !cap.requires_vulkan_video {
        true
    } else if vulkan.vulkan_video == Some(false) {
        false
    } else {
        let decode_ok = if cap.requires_vulkan_video_decode {
            if vulkan.vulkan_video == Some(true) || !vulkan.vulkan_video_decode_codecs.is_empty() {
                if vulkan.vulkan_video_decode_codecs.is_empty() {
                    false
                } else {
                    match cap.required_hw_decoder() {
                        Some(req_dec) => vulkan
                            .vulkan_video_decode_codecs
                            .iter()
                            .any(|c| c.eq_ignore_ascii_case(req_dec)),
                        None => cap.decoder.is_none(),
                    }
                }
            } else {
                true
            }
        } else {
            true
        };

        let encode_ok = match cap.required_encoder() {
            Some(enc)
                if enc.to_ascii_lowercase().ends_with("_vulkan")
                    && (vulkan.vulkan_video == Some(true)
                        || !vulkan.vulkan_video_encode_codecs.is_empty()) =>
            {
                vulkan_video_codec_for_encoder(enc).is_some_and(|codec| {
                    vulkan
                        .vulkan_video_encode_codecs
                        .iter()
                        .any(|c| c.eq_ignore_ascii_case(codec))
                })
            }
            _ => true,
        };

        decode_ok && encode_ok
    };

    let native_decoder_ok =
        if cap.requires_vulkan_video_decode && !cap.requires_non_vulkan_hw_decode {
            native_vulkan_video_ok
        } else {
            hw_decoder_supported_on_worker(cap, worker_hw_decoders)
        };
    let native_ok = native_encoder_ok
        && native_node_ok
        && native_decoder_ok
        && native_vulkan_compute_ok
        && native_vulkan_video_ok;

    if mode == BackendAdaptMode::PreferQsv
        && cap.hwaccel == Some(HwAccel::Vaapi)
        && can_adapt_vaapi_to_qsv(args, cap)
        && worker_has_intel_node(worker_nodes)
        && cap
            .required_encoder()
            .and_then(vaapi_to_qsv_encoder)
            .is_some_and(|enc| encoder_in_list(enc, worker_encoders))
        && hw_decoder_supported_on_worker(cap, worker_hw_decoders)
    {
        return Some(AdaptedTargetBackend::Qsv);
    }

    if native_ok {
        return Some(AdaptedTargetBackend::Native);
    }

    if matches!(
        mode,
        BackendAdaptMode::Gpu | BackendAdaptMode::PreferQsv | BackendAdaptMode::All
    ) {
        if can_adapt_qsv_to_vaapi(args, cap)
            && worker_has_vaapi_node(worker_nodes, cap.requires_vaapi_tonemap)
            && hw_decoder_supported_on_worker(cap, worker_hw_decoders)
            && native_vulkan_compute_ok
        {
            let target_enc_ok = match cap.required_encoder() {
                Some(enc) => {
                    let mapped = qsv_to_vaapi_encoder(enc).unwrap_or(enc);
                    encoder_in_list(mapped, worker_encoders)
                }
                None => true,
            };
            if target_enc_ok {
                return Some(AdaptedTargetBackend::Vaapi);
            }
        }

        if can_adapt_vaapi_to_qsv(args, cap)
            && worker_has_intel_node(worker_nodes)
            && cap
                .required_encoder()
                .and_then(vaapi_to_qsv_encoder)
                .is_some_and(|enc| encoder_in_list(enc, worker_encoders))
            && hw_decoder_supported_on_worker(cap, worker_hw_decoders)
        {
            return Some(AdaptedTargetBackend::Qsv);
        }
    }

    if mode == BackendAdaptMode::All
        && can_adapt_hw_to_cpu(args, cap)
        && cap
            .required_encoder()
            .and_then(hw_to_cpu_encoder)
            .is_some_and(|enc| encoder_in_list(enc, worker_encoders))
    {
        return Some(AdaptedTargetBackend::Cpu);
    }

    None
}

/// Plans whether a worker with `mode`, `worker_encoders`, `worker_hw_decoders`, and `worker_nodes`
/// can execute `args` natively or by adapting to another backend (`Vaapi`, `Qsv`, or `Cpu`).
pub fn plan_backend_adaptation<S: AsRef<str>>(
    args: &[S],
    cap: &Capability,
    mode: BackendAdaptMode,
    worker_encoders: &[String],
    worker_hw_decoders: &[String],
    worker_nodes: &[af_hardware::RenderNode],
) -> Option<AdaptedTargetBackend> {
    plan_backend_adaptation_with_vulkan(
        args,
        cap,
        mode,
        worker_encoders,
        worker_hw_decoders,
        worker_nodes,
        &WorkerVulkanCapabilities::default(),
    )
}

/// Rewrites `ffmpeg` arguments to target `target` (`Native`, `Vaapi`, `Qsv`, or `Cpu`),
/// strictly respecting CLI token boundaries, `--`, input vs output sections, and quoted/escaped
/// filtergraphs so media paths, subtitle paths, and metadata values are never corrupted.
pub fn adapt_args_for_backend<S: AsRef<str>>(
    args: &[S],
    target: AdaptedTargetBackend,
    render_node: Option<&str>,
) -> Result<Vec<String>, String> {
    match target {
        AdaptedTargetBackend::Native => Ok(args.iter().map(|s| s.as_ref().to_string()).collect()),
        AdaptedTargetBackend::Vaapi => adapt_qsv_to_vaapi(args, render_node),
        AdaptedTargetBackend::Qsv => adapt_vaapi_to_qsv(args, render_node),
        AdaptedTargetBackend::Cpu => adapt_hw_to_cpu(args, None),
    }
}

/// Adapts a hardware job to CPU like [`adapt_args_for_backend`] with
/// [`AdaptedTargetBackend::Cpu`], using an operator-chosen x264/x265 preset
/// (`AF_TRANSCODE_CPU_PRESET`).
///
/// `Some(preset)` must be a valid x264 preset name; it replaces any preset the job carries and is
/// inserted after the CPU encoder when the job has none. `None` keeps the default behaviour: a
/// valid preset already in the job is kept, anything else becomes [`DEFAULT_CPU_PRESET`].
pub fn adapt_args_for_cpu<S: AsRef<str>>(
    args: &[S],
    preset_override: Option<&str>,
) -> Result<Vec<String>, String> {
    match preset_override {
        Some(preset) => {
            let preset = preset.trim().to_ascii_lowercase();
            if !is_valid_x264_preset(&preset) {
                return Err(format!("invalid CPU encoder preset '{preset}'"));
            }
            adapt_hw_to_cpu(args, Some(&preset))
        }
        None => adapt_hw_to_cpu(args, None),
    }
}

fn rewrite_other_init_hw_device_for_vaapi(
    spec: &str,
    render_node: Option<&str>,
    qsv_dev_names: &[String],
    vaapi_dev_name: &str,
) -> String {
    let (main_part, opts_tail) = match spec.find(',') {
        Some(comma_idx) => (&spec[..comma_idx], &spec[comma_idx..]),
        None => (spec, ""),
    };

    let derived_at = match (main_part.find('@'), main_part.find(':')) {
        (Some(at_idx), None) => Some(at_idx),
        (Some(at_idx), Some(colon_idx)) if at_idx < colon_idx => Some(at_idx),
        _ => None,
    };

    if let Some(at_idx) = derived_at {
        let before_at = &main_part[..at_idx];
        let source_name = &main_part[at_idx + 1..];
        if qsv_dev_names.iter().any(|q| q == source_name) || source_name.eq_ignore_ascii_case("qsv")
        {
            return format!("{before_at}@{vaapi_dev_name}{opts_tail}");
        }
        return spec.to_string();
    }

    if let Some(node) = render_node {
        rewrite_init_hw_device_spec(spec, None, node)
    } else {
        spec.to_string()
    }
}

fn adapt_qsv_to_vaapi<S: AsRef<str>>(
    args: &[S],
    render_node: Option<&str>,
) -> Result<Vec<String>, String> {
    let (_, last_input_idx) = find_first_and_last_input_idx(args);

    let mut has_vaapi_init = false;
    let mut has_vaapi_device = false;
    let mut vaapi_dev_name = "va".to_string();
    let mut qsv_dev_names: Vec<String> = Vec::new();
    let mut references_qsv_device_alias = false;
    let mut fallback_qsv_node: Option<String> = None;

    {
        let mut i = 0usize;
        while i < args.len() {
            let arg = args[i].as_ref();
            if arg == "--" {
                break;
            }
            let next = args.get(i + 1).map(AsRef::as_ref);
            let base_arg = base_option_name(arg);
            if base_arg == "-init_hw_device" {
                if let Some(spec) = next {
                    let (hw, dev) = parse_init_hw_device(spec);
                    match hw {
                        Some(HwAccel::Vaapi) => {
                            has_vaapi_init = true;
                            if let Some(name) = parse_init_hw_device_name(spec) {
                                vaapi_dev_name = name.to_string();
                            }
                        }
                        Some(HwAccel::Qsv) => {
                            if let Some(name) = parse_init_hw_device_name(spec) {
                                push_unique(&mut qsv_dev_names, name.to_string());
                            }
                            if fallback_qsv_node.is_none() {
                                if let Some(d) = dev.filter(|d| is_valid_render_node_path(d)) {
                                    fallback_qsv_node = Some(d.to_string());
                                }
                            }
                        }
                        _ => {}
                    }
                    i += 2;
                    continue;
                }
            } else if base_arg == "-qsv_device" {
                if let Some(val) = next {
                    if fallback_qsv_node.is_none() && is_valid_render_node_path(val) {
                        fallback_qsv_node = Some(val.to_string());
                    }
                    i += 2;
                    continue;
                }
            } else if base_arg == "-vaapi_device" {
                has_vaapi_device = true;
                i += 2;
                continue;
            } else if base_arg == "-filter_hw_device" || is_hwaccel_device_flag(arg) {
                if let Some(val) = next {
                    if val.eq_ignore_ascii_case("qsv") {
                        references_qsv_device_alias = true;
                    }
                    i += 2;
                    continue;
                }
            } else if option_takes_value(arg) {
                i += 2;
                continue;
            }
            i += 1;
        }
    }

    let ensure_vaapi_name = if !qsv_dev_names.is_empty() || references_qsv_device_alias {
        Some(vaapi_dev_name.as_str())
    } else {
        None
    };

    let target_node = render_node
        .or(fallback_qsv_node.as_deref())
        .unwrap_or("/dev/dri/renderD128");
    let mut emitted_vaapi_init = has_vaapi_init;
    let mut out = Vec::with_capacity(args.len() + 2);
    let mut i = 0usize;
    let mut after_double_dash = false;

    while i < args.len() {
        let arg = args[i].as_ref();
        if after_double_dash {
            out.push(arg.to_string());
            i += 1;
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            out.push(arg.to_string());
            i += 1;
            continue;
        }
        let next = args.get(i + 1).map(AsRef::as_ref);
        let base_arg = base_option_name(arg);

        if base_arg == "-init_hw_device" {
            if let Some(spec) = next {
                let (hw, _) = parse_init_hw_device(spec);
                match hw {
                    Some(HwAccel::Vaapi) => {
                        out.push(arg.to_string());
                        out.push(format_vaapi_init_spec(
                            spec,
                            render_node,
                            true,
                            ensure_vaapi_name,
                        ));
                    }
                    Some(HwAccel::Qsv) => {
                        if !emitted_vaapi_init {
                            out.push("-init_hw_device".to_string());
                            out.push(format!("vaapi={vaapi_dev_name}:{target_node}"));
                            emitted_vaapi_init = true;
                        }
                    }
                    _ => {
                        out.push(arg.to_string());
                        out.push(rewrite_other_init_hw_device_for_vaapi(
                            spec,
                            render_node,
                            &qsv_dev_names,
                            &vaapi_dev_name,
                        ));
                    }
                }
                i += 2;
                continue;
            }
        } else if base_arg == "-qsv_device" {
            if next.is_some() {
                if !emitted_vaapi_init {
                    out.push("-init_hw_device".to_string());
                    out.push(format!("vaapi={vaapi_dev_name}:{target_node}"));
                    emitted_vaapi_init = true;
                }
                i += 2;
                continue;
            }
        } else if base_arg == "-vaapi_device" {
            if let Some(val) = next {
                out.push(arg.to_string());
                if let Some(node) = render_node.filter(|_| is_valid_render_node_path(val)) {
                    out.push(node.to_string());
                } else {
                    out.push(val.to_string());
                }
                i += 2;
                continue;
            }
        } else if base_arg == "-filter_hw_device" {
            if let Some(val) = next {
                out.push(arg.to_string());
                if qsv_dev_names.iter().any(|q| q == val) || val.eq_ignore_ascii_case("qsv") {
                    out.push(vaapi_dev_name.clone());
                } else {
                    out.push(val.to_string());
                }
                i += 2;
                continue;
            }
        } else if is_hwaccel_flag(arg) || is_hwaccel_output_format_flag(arg) {
            if let Some(val) = next {
                out.push(arg.to_string());
                if val.eq_ignore_ascii_case("qsv") {
                    out.push("vaapi".to_string());
                } else {
                    out.push(val.to_string());
                }
                i += 2;
                continue;
            }
        } else if is_hwaccel_device_flag(arg) {
            if let Some(val) = next {
                out.push(arg.to_string());
                if qsv_dev_names.iter().any(|q| q == val) || val.eq_ignore_ascii_case("qsv") {
                    out.push(vaapi_dev_name.clone());
                } else if let Some(node) = render_node.filter(|_| is_valid_render_node_path(val)) {
                    out.push(node.to_string());
                } else {
                    out.push(val.to_string());
                }
                i += 2;
                continue;
            }
        } else if is_video_codec_flag(arg) {
            if let Some(val) = next {
                let is_output = last_input_idx.is_none_or(|pos| i > pos + 1);
                let lower = val.trim().to_ascii_lowercase();
                if is_output {
                    if lower.ends_with("_qsv") {
                        let mapped = qsv_to_vaapi_encoder(&lower).ok_or_else(|| {
                            format!("unsupported QSV encoder '{val}' for VA-API adaptation")
                        })?;
                        out.push(arg.to_string());
                        out.push(mapped.to_string());
                    } else {
                        out.push(arg.to_string());
                        out.push(val.to_string());
                    }
                } else if lower.ends_with("_qsv") {
                    let base = hw_decoder_to_base_codec(&lower).ok_or_else(|| {
                        format!("unsupported QSV decoder '{val}' for VA-API adaptation")
                    })?;
                    out.push(arg.to_string());
                    out.push(base.to_string());
                } else {
                    out.push(arg.to_string());
                    out.push(val.to_string());
                }
                i += 2;
                continue;
            }
        } else if is_qsv_only_flag_to_strip(arg) {
            if next.is_some() {
                i += 2;
                continue;
            }
        } else if base_arg == "-global_quality" {
            if let Some(val) = next {
                let rewritten_flag = if let Some(suffix) = arg.strip_prefix("-global_quality") {
                    format!("-qp{suffix}")
                } else {
                    "-qp".to_string()
                };
                out.push(rewritten_flag);
                out.push(val.to_string());
                i += 2;
                continue;
            }
        } else if is_video_filter_flag(arg) {
            if let Some(val) = next {
                let translated = translate_filtergraph_qsv_to_vaapi(val)?;
                out.push(arg.to_string());
                out.push(translated);
                i += 2;
                continue;
            }
        } else if option_takes_value(arg) {
            out.push(arg.to_string());
            if let Some(val) = next {
                out.push(val.to_string());
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        out.push(arg.to_string());
        i += 1;
    }

    if !emitted_vaapi_init && !has_vaapi_device {
        if let Some(node) = render_node {
            let mut prefixed = Vec::with_capacity(out.len() + 2);
            prefixed.push("-init_hw_device".to_string());
            prefixed.push(format!("vaapi={vaapi_dev_name}:{node}"));
            prefixed.extend(out);
            return Ok(prefixed);
        }
    }

    Ok(out)
}

fn adapt_vaapi_to_qsv<S: AsRef<str>>(
    args: &[S],
    render_node: Option<&str>,
) -> Result<Vec<String>, String> {
    let (_, last_input_idx) = find_first_and_last_input_idx(args);

    let mut vaapi_dev_name = "va".to_string();
    let mut fallback_vaapi_node: Option<String> = None;
    let mut has_filter_hw_device = false;
    let mut saw_supported_vaapi_encoder = false;

    {
        let mut i = 0usize;
        while i < args.len() {
            let arg = args[i].as_ref();
            if arg == "--" {
                break;
            }
            let next = args.get(i + 1).map(AsRef::as_ref);
            let base_arg = base_option_name(arg);
            if base_arg == "-init_hw_device" {
                if let Some(spec) = next {
                    let (hw, dev) = parse_init_hw_device(spec);
                    match hw {
                        Some(HwAccel::Vaapi) => {
                            if let Some(name) = parse_init_hw_device_name(spec) {
                                vaapi_dev_name = name.to_string();
                            }
                            if fallback_vaapi_node.is_none() {
                                if let Some(d) = dev.filter(|d| is_valid_render_node_path(d)) {
                                    fallback_vaapi_node = Some(d.to_string());
                                }
                            }
                        }
                        Some(HwAccel::OpenCl | HwAccel::Vulkan | HwAccel::Cuda) => {
                            return Err(format!(
                                "cannot adapt mixed {} pipeline from VA-API to QSV",
                                hw.unwrap().as_str()
                            ));
                        }
                        _ => {}
                    }
                    i += 2;
                    continue;
                }
            } else if base_arg == "-vaapi_device" {
                if let Some(val) = next {
                    if fallback_vaapi_node.is_none() && is_valid_render_node_path(val) {
                        fallback_vaapi_node = Some(val.to_string());
                    }
                    i += 2;
                    continue;
                }
            } else if base_arg == "-filter_hw_device" {
                has_filter_hw_device = true;
                i += 2;
                continue;
            } else if is_video_codec_flag(arg) {
                if let Some(val) = next {
                    let is_output = last_input_idx.is_none_or(|pos| i > pos + 1);
                    if is_output {
                        if vaapi_to_qsv_encoder(val).is_some() {
                            saw_supported_vaapi_encoder = true;
                        } else if val.to_ascii_lowercase().ends_with("_vaapi") {
                            return Err(format!(
                                "unsupported VA-API encoder '{val}' for QSV adaptation"
                            ));
                        }
                    }
                    i += 2;
                    continue;
                }
            } else if option_takes_value(arg) {
                i += 2;
                continue;
            }
            i += 1;
        }
    }

    if !saw_supported_vaapi_encoder {
        return Err(
            "VA-API to QSV adaptation requires h264_vaapi or hevc_vaapi output encoder".to_string(),
        );
    }

    let qsv_dev_name = if vaapi_dev_name == "qs" { "qsv0" } else { "qs" };
    let target_node = render_node
        .or(fallback_vaapi_node.as_deref())
        .unwrap_or("/dev/dri/renderD128");
    let mut emitted_qsv_init = false;
    let mut out = Vec::with_capacity(args.len() + 4);
    let mut i = 0usize;
    let mut after_double_dash = false;

    while i < args.len() {
        let arg = args[i].as_ref();
        if after_double_dash {
            out.push(arg.to_string());
            i += 1;
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            out.push(arg.to_string());
            i += 1;
            continue;
        }
        let next = args.get(i + 1).map(AsRef::as_ref);
        let base_arg = base_option_name(arg);

        if base_arg == "-init_hw_device" {
            if let Some(spec) = next {
                let (hw, _) = parse_init_hw_device(spec);
                if hw == Some(HwAccel::Vaapi) {
                    out.push(arg.to_string());
                    out.push(format_vaapi_init_spec(
                        spec,
                        render_node,
                        false,
                        Some(&vaapi_dev_name),
                    ));
                    if !emitted_qsv_init {
                        out.push("-init_hw_device".to_string());
                        out.push(format!("qsv={qsv_dev_name}@{vaapi_dev_name}"));
                        emitted_qsv_init = true;
                    }
                } else {
                    out.push(arg.to_string());
                    out.push(spec.to_string());
                }
                i += 2;
                continue;
            }
        } else if base_arg == "-vaapi_device" {
            if next.is_some() {
                if !emitted_qsv_init {
                    out.push("-init_hw_device".to_string());
                    out.push(format!("vaapi={vaapi_dev_name}:{target_node}"));
                    out.push("-init_hw_device".to_string());
                    out.push(format!("qsv={qsv_dev_name}@{vaapi_dev_name}"));
                    if !has_filter_hw_device {
                        out.push("-filter_hw_device".to_string());
                        out.push(qsv_dev_name.to_string());
                    }
                    emitted_qsv_init = true;
                }
                i += 2;
                continue;
            }
        } else if base_arg == "-filter_hw_device" {
            if let Some(val) = next {
                out.push(arg.to_string());
                if val == vaapi_dev_name
                    || val.eq_ignore_ascii_case("va")
                    || val.eq_ignore_ascii_case("vaapi")
                {
                    out.push(qsv_dev_name.to_string());
                } else {
                    out.push(val.to_string());
                }
                i += 2;
                continue;
            }
        } else if is_hwaccel_flag(arg) || is_hwaccel_output_format_flag(arg) {
            if let Some(val) = next {
                out.push(arg.to_string());
                if val.eq_ignore_ascii_case("vaapi") {
                    out.push("qsv".to_string());
                } else {
                    out.push(val.to_string());
                }
                i += 2;
                continue;
            }
        } else if is_hwaccel_device_flag(arg) {
            if let Some(val) = next {
                out.push(arg.to_string());
                if val == vaapi_dev_name || is_valid_render_node_path(val) {
                    out.push(qsv_dev_name.to_string());
                } else {
                    out.push(val.to_string());
                }
                i += 2;
                continue;
            }
        } else if is_video_codec_flag(arg) {
            if let Some(val) = next {
                let is_output = last_input_idx.is_none_or(|pos| i > pos + 1);
                if is_output {
                    if let Some(qsv_enc) = vaapi_to_qsv_encoder(val) {
                        out.push(arg.to_string());
                        out.push(qsv_enc.to_string());
                    } else {
                        out.push(arg.to_string());
                        out.push(val.to_string());
                    }
                } else if let Some(qsv_dec) = base_decoder_to_qsv(val) {
                    out.push(arg.to_string());
                    out.push(qsv_dec.to_string());
                } else {
                    out.push(arg.to_string());
                    out.push(val.to_string());
                }
                i += 2;
                continue;
            }
        } else if base_arg == "-rc_mode" {
            if next.is_some() {
                i += 2;
                continue;
            }
        } else if base_arg == "-qp" {
            if let Some(val) = next {
                let rewritten_flag = if let Some(suffix) = arg.strip_prefix("-qp") {
                    format!("-global_quality{suffix}")
                } else {
                    "-global_quality".to_string()
                };
                out.push(rewritten_flag);
                out.push(val.to_string());
                i += 2;
                continue;
            }
        } else if is_video_filter_flag(arg) {
            if let Some(val) = next {
                let translated = translate_filtergraph_vaapi_to_qsv(val)?;
                out.push(arg.to_string());
                out.push(translated);
                i += 2;
                continue;
            }
        } else if option_takes_value(arg) {
            out.push(arg.to_string());
            if let Some(val) = next {
                out.push(val.to_string());
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        out.push(arg.to_string());
        i += 1;
    }

    if !emitted_qsv_init {
        let mut prefixed = Vec::with_capacity(out.len() + 4);
        prefixed.push("-init_hw_device".to_string());
        prefixed.push(format!("vaapi={vaapi_dev_name}:{target_node}"));
        prefixed.push("-init_hw_device".to_string());
        prefixed.push(format!("qsv={qsv_dev_name}@{vaapi_dev_name}"));
        prefixed.extend(out);
        return Ok(prefixed);
    }

    Ok(out)
}

/// x264/x265 preset inserted when a hardware job is adapted to CPU and neither the job nor
/// `AF_TRANSCODE_CPU_PRESET` supplies a valid one.
pub const DEFAULT_CPU_PRESET: &str = "veryfast";

/// Optional CPU-adaptation capability: the worker strips jellyfin-ffmpeg's `hwupload_vaapi`
/// filter, which Jellyfin emits for software-decode + VA-API-encode jobs. Workers advertise it in
/// [`crate::capabilities::TranscodeCapabilities::cpu_adapt_features`].
pub const CPU_ADAPT_FEATURE_HWUPLOAD_VAAPI: &str = "hwupload_vaapi";

/// Every optional CPU-adaptation capability this build supports; workers advertise this list so
/// controllers never send an older worker a job it would reject after `Start`.
pub const SUPPORTED_CPU_ADAPT_FEATURES: &[&str] = &[CPU_ADAPT_FEATURE_HWUPLOAD_VAAPI];

/// Lists the optional CPU-adaptation capabilities (see [`SUPPORTED_CPU_ADAPT_FEATURES`]) that
/// adapting `args` to CPU relies on. A controller must only offload such a job to a CPU worker
/// that advertises every returned feature: older worker builds fail the adaptation after the job
/// has been sent, which the controller cannot safely retry locally.
pub fn required_cpu_adapt_features<S: AsRef<str>>(args: &[S]) -> Vec<&'static str> {
    let mut features = Vec::new();
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_ref();
        if arg == "--" {
            break;
        }
        let next = args.get(i + 1).map(AsRef::as_ref);
        if is_video_filter_flag(arg) {
            if let Some(graph) = next {
                let uses_hwupload_vaapi = split_filtergraph_nodes(graph)
                    .into_iter()
                    .filter_map(parse_filter_node)
                    .any(|(name, _)| name.eq_ignore_ascii_case("hwupload_vaapi"));
                if uses_hwupload_vaapi {
                    push_unique(&mut features, CPU_ADAPT_FEATURE_HWUPLOAD_VAAPI);
                }
                i += 2;
                continue;
            }
        }
        if option_takes_value(arg) && next.is_some() {
            i += 2;
            continue;
        }
        i += 1;
    }
    features
}

fn adapt_hw_to_cpu<S: AsRef<str>>(
    args: &[S],
    preset_override: Option<&str>,
) -> Result<Vec<String>, String> {
    let (_, last_input_idx) = find_first_and_last_input_idx(args);

    let mut has_preset = false;
    let mut saw_supported_encoder = false;

    {
        let mut i = 0usize;
        while i < args.len() {
            let arg = args[i].as_ref();
            if arg == "--" {
                break;
            }
            let next = args.get(i + 1).map(AsRef::as_ref);
            if base_option_name(arg) == "-preset" {
                if next.is_some() {
                    has_preset = true;
                    i += 2;
                    continue;
                }
            } else if is_video_codec_flag(arg) {
                if let Some(val) = next {
                    let is_output = last_input_idx.is_none_or(|pos| i > pos + 1);
                    if is_output && !val.eq_ignore_ascii_case("copy") {
                        if hw_to_cpu_encoder(val).is_some() {
                            saw_supported_encoder = true;
                        } else {
                            return Err(format!(
                                "cannot adapt non-H.264/HEVC encoder '{val}' to CPU"
                            ));
                        }
                    }
                    i += 2;
                    continue;
                }
            } else if option_takes_value(arg) {
                i += 2;
                continue;
            }
            i += 1;
        }
    }

    if !saw_supported_encoder {
        return Err("HW to CPU adaptation requires an H.264 or HEVC output encoder".to_string());
    }

    let mut out = Vec::with_capacity(args.len() + 2);
    let mut inserted_preset = has_preset;
    let mut i = 0usize;
    let mut after_double_dash = false;

    while i < args.len() {
        let arg = args[i].as_ref();
        if after_double_dash {
            out.push(arg.to_string());
            i += 1;
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            out.push(arg.to_string());
            i += 1;
            continue;
        }
        let next = args.get(i + 1).map(AsRef::as_ref);
        let base_arg = base_option_name(arg);

        if is_cpu_stripped_hw_flag(arg) {
            if next.is_some() {
                i += 2;
                continue;
            }
        } else if base_arg == "-preset" {
            if let Some(val) = next {
                out.push(arg.to_string());
                let preset = match preset_override {
                    Some(preset) => preset,
                    None if is_valid_x264_preset(val) => val,
                    None => DEFAULT_CPU_PRESET,
                };
                out.push(preset.to_string());
                i += 2;
                continue;
            }
        } else if base_arg == "-pix_fmt" {
            if let Some(val) = next {
                out.push(arg.to_string());
                if parse_hwaccel_name(val).is_some() {
                    out.push("yuv420p".to_string());
                } else {
                    out.push(val.to_string());
                }
                i += 2;
                continue;
            }
        } else if is_video_codec_flag(arg) {
            if let Some(val) = next {
                let is_output = last_input_idx.is_none_or(|pos| i > pos + 1);
                if is_output {
                    if let Some(cpu_enc) = hw_to_cpu_encoder(val) {
                        out.push(arg.to_string());
                        out.push(cpu_enc.to_string());
                        if !inserted_preset {
                            out.push("-preset".to_string());
                            out.push(preset_override.unwrap_or(DEFAULT_CPU_PRESET).to_string());
                            inserted_preset = true;
                        }
                    } else {
                        out.push(arg.to_string());
                        out.push(val.to_string());
                    }
                } else {
                    let lower = val.trim().to_ascii_lowercase();
                    if lower.ends_with("_qsv")
                        || lower.ends_with("_cuvid")
                        || lower.ends_with("_vulkan")
                    {
                        let base = hw_decoder_to_base_codec(&lower).ok_or_else(|| {
                            format!("unsupported hardware decoder '{val}' for CPU adaptation")
                        })?;
                        out.push(arg.to_string());
                        out.push(base.to_string());
                    } else {
                        out.push(arg.to_string());
                        out.push(val.to_string());
                    }
                }
                i += 2;
                continue;
            }
        } else if is_video_filter_flag(arg) {
            if let Some(val) = next {
                let translated = translate_filtergraph_hw_to_cpu(val)?;
                if !translated.is_empty() {
                    out.push(arg.to_string());
                    out.push(translated);
                }
                i += 2;
                continue;
            }
        } else if option_takes_value(arg) {
            out.push(arg.to_string());
            if let Some(val) = next {
                out.push(val.to_string());
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        out.push(arg.to_string());
        i += 1;
    }

    Ok(out)
}

/// Returns `true` for the VA-API encoders whose B-frame use [`apply_vaapi_max_bframes`] caps.
fn is_vaapi_bframe_encoder(encoder: &str) -> bool {
    matches!(
        encoder.trim().to_ascii_lowercase().as_str(),
        "h264_vaapi" | "hevc_vaapi" | "av1_vaapi"
    )
}

/// Caps B-frames for VA-API encodes (`AF_TRANSCODE_VAAPI_BFRAMES`).
///
/// Inserts `-bf[:spec] <max_bframes>` right after every output `h264_vaapi`, `hevc_vaapi`, or
/// `av1_vaapi` codec selection, reusing that codec flag's stream specifier (`-codec:v:0` gives
/// `-bf:v:0`; `-vcodec` gives `-bf:v`). A job that already sets `-bf` keeps its own value, input
/// options and everything after `--` are left alone, and jobs without a VA-API encoder come back
/// unchanged. Mesa enables B-frames for VA-API H.264 by default; on integrated GPUs with a
/// single encode engine (for example AMD VCN 3) they can cost about a third of the encode
/// throughput.
pub fn apply_vaapi_max_bframes<S: AsRef<str>>(args: &[S], max_bframes: u32) -> Vec<String> {
    let (_, last_input_idx) = find_first_and_last_input_idx(args);
    let mut inserts: Vec<(usize, String)> = Vec::new();
    let mut has_explicit_bframes = false;

    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_ref();
        if arg == "--" {
            break;
        }
        let next = args.get(i + 1).map(AsRef::as_ref);
        if base_option_name(arg) == "-bf" && next.is_some() {
            has_explicit_bframes = true;
            i += 2;
            continue;
        }
        if is_video_codec_flag(arg) {
            if let Some(encoder) = next {
                let is_output = last_input_idx.is_some_and(|li| i > li + 1);
                if is_output && is_vaapi_bframe_encoder(encoder) {
                    let spec = option_stream_specifier(arg).unwrap_or("v");
                    inserts.push((i + 1, format!("-bf:{spec}")));
                }
                i += 2;
                continue;
            }
        }
        if option_takes_value(arg) && next.is_some() {
            i += 2;
            continue;
        }
        i += 1;
    }

    if has_explicit_bframes || inserts.is_empty() {
        return args.iter().map(|s| s.as_ref().to_string()).collect();
    }

    let value = max_bframes.to_string();
    let mut out = Vec::with_capacity(args.len() + inserts.len() * 2);
    let mut pending = inserts.into_iter().peekable();
    for (idx, arg) in args.iter().enumerate() {
        out.push(arg.as_ref().to_string());
        while let Some((_, flag)) = pending.next_if(|(after, _)| *after == idx) {
            out.push(flag);
            out.push(value.clone());
        }
    }
    out
}

fn is_thread_cap_flag(flag: &str) -> bool {
    matches!(
        base_option_name(flag),
        "-threads" | "-filter_threads" | "-filter_complex_threads"
    )
}

fn is_threads_option_flag(flag: &str) -> bool {
    base_option_name(flag) == "-threads"
}

fn is_video_or_global_threads_flag(flag: &str) -> bool {
    base_option_name(flag) == "-threads"
        && option_stream_specifier(flag).is_none_or(spec_targets_video)
}

fn clamp_thread_value(val: &str, max_threads: usize) -> String {
    let trimmed = val.trim();
    if trimmed == "0" || trimmed.eq_ignore_ascii_case("auto") {
        return max_threads.to_string();
    }
    if let Ok(n) = trimmed.parse::<usize>() {
        if n == 0 || n > max_threads {
            return max_threads.to_string();
        }
    }
    val.to_string()
}

/// Applies a worker-local FFmpeg thread cap (`>= 1`) to `-threads`, `-filter_threads`, and
/// `-filter_complex_threads`, clamping `"0"` or values exceeding `max_threads` while preserving
/// smaller explicit positive values, injecting `-threads <max_threads>` for input and output
/// sections when omitted for video/global streams, and injecting `-filter_complex_threads`
/// whenever `-filter_complex` or `-lavfi` is used without an explicit cap.
pub fn apply_ffmpeg_thread_cap<S: AsRef<str>>(args: &[S], max_threads: usize) -> Vec<String> {
    let cap = max_threads.max(1);
    let cap_str = cap.to_string();

    let (first_input_idx, last_input_idx) = find_first_and_last_input_idx(args);
    let mut has_input_threads = false;
    let mut has_output_threads = false;
    let mut has_filter_complex_threads = false;
    let mut first_filter_complex_idx: Option<usize> = None;
    let mut output_vcodec_insert_after: Option<usize> = None;
    let mut final_output_insert_before: Option<usize> = None;

    {
        let mut i = 0usize;
        let mut after_double_dash = false;
        let mut double_dash_idx: Option<usize> = None;
        while i < args.len() {
            let arg = args[i].as_ref();
            if after_double_dash {
                if last_input_idx.is_some() {
                    final_output_insert_before = double_dash_idx.or(Some(i));
                }
                i += 1;
                continue;
            }
            if arg == "--" {
                after_double_dash = true;
                double_dash_idx = Some(i);
                i += 1;
                continue;
            }

            let base_arg = base_option_name(arg);
            if base_arg == "-filter_complex_threads" && args.get(i + 1).is_some() {
                has_filter_complex_threads = true;
                i += 2;
                continue;
            }

            if matches!(base_arg, "-filter_complex" | "-lavfi") && args.get(i + 1).is_some() {
                if first_filter_complex_idx.is_none() {
                    first_filter_complex_idx = Some(i);
                }
                i += 2;
                continue;
            }

            if is_threads_option_flag(arg) && args.get(i + 1).is_some() {
                if is_video_or_global_threads_flag(arg) {
                    if first_input_idx.is_some_and(|fi| i < fi) {
                        has_input_threads = true;
                    } else if last_input_idx.is_some_and(|li| i > li + 1) {
                        has_output_threads = true;
                    }
                }
                i += 2;
                continue;
            }

            if is_video_codec_flag(arg) && args.get(i + 1).is_some() {
                if last_input_idx.is_some_and(|li| i > li + 1)
                    && output_vcodec_insert_after.is_none()
                {
                    output_vcodec_insert_after = Some(i + 1);
                }
                i += 2;
                continue;
            }

            let is_output_section = last_input_idx.is_some_and(|li| i > li + 1);
            if option_takes_value(arg) && !would_swallow_final_output(args, i, is_output_section) {
                i += 2;
                continue;
            }

            if is_output_section && (!arg.starts_with('-') || arg == "-") {
                final_output_insert_before = Some(i);
            }

            i += 1;
        }
    }

    let need_input_insert = first_input_idx.filter(|_| !has_input_threads);
    let need_filter_complex_threads_before =
        first_filter_complex_idx.filter(|_| !has_filter_complex_threads);
    let need_output_insert_after_vcodec = if last_input_idx.is_some()
        && final_output_insert_before.is_some()
        && !has_output_threads
    {
        output_vcodec_insert_after
    } else {
        None
    };
    let need_output_insert_before_pos = if last_input_idx.is_some()
        && !has_output_threads
        && need_output_insert_after_vcodec.is_none()
    {
        final_output_insert_before
    } else {
        None
    };

    let mut out = Vec::with_capacity(args.len() + 6);
    let mut i = 0usize;
    let mut after_double_dash = false;

    while i < args.len() {
        if need_input_insert == Some(i) {
            out.push("-threads".to_string());
            out.push(cap_str.clone());
        }
        if need_filter_complex_threads_before == Some(i) {
            out.push("-filter_complex_threads".to_string());
            out.push(cap_str.clone());
        }
        if need_output_insert_before_pos == Some(i) {
            out.push("-threads".to_string());
            out.push(cap_str.clone());
        }

        let arg = args[i].as_ref();
        if after_double_dash {
            out.push(arg.to_string());
            i += 1;
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            out.push(arg.to_string());
            i += 1;
            continue;
        }

        if is_thread_cap_flag(arg) {
            out.push(arg.to_string());
            if let Some(val) = args.get(i + 1).map(AsRef::as_ref) {
                out.push(clamp_thread_value(val, cap));
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        if option_takes_value(arg) && need_output_insert_before_pos != Some(i + 1) {
            out.push(arg.to_string());
            if let Some(val) = args.get(i + 1).map(AsRef::as_ref) {
                out.push(val.to_string());
                if need_output_insert_after_vcodec == Some(i + 1) {
                    out.push("-threads".to_string());
                    out.push(cap_str.clone());
                }
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        out.push(arg.to_string());
        i += 1;
    }

    out
}

fn is_positive_integer_dim(raw: &str) -> bool {
    raw.trim().parse::<u32>().is_ok_and(|n| n > 0)
}

fn is_valid_pre_scale_dims(w: &str, h: &str) -> bool {
    let w = w.trim();
    let h = h.trim();
    (is_positive_integer_dim(w) && is_positive_integer_dim(h))
        || (w == "-2" && is_positive_integer_dim(h))
        || (is_positive_integer_dim(w) && h == "-2")
}

fn is_forbidden_post_placebo_filter(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "subtitles" | "ass" | "overlay" | "crop" | "pad" | "transpose" | "rotate" | "deinterlace"
    ) || name_lower.starts_with("overlay_")
        || name_lower.starts_with("deinterlace_")
        || name_lower.starts_with("transpose_")
}

fn hwmap_derives_vulkan_forward(args: &str) -> bool {
    let mut derives_vulkan = false;
    let mut is_reverse = false;
    for part in split_filter_args(args) {
        if let Some((k, v)) = part.split_once('=') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("derive_device") && val.eq_ignore_ascii_case("vulkan") {
                derives_vulkan = true;
            } else if key.eq_ignore_ascii_case("reverse") && matches!(val, "1" | "true") {
                is_reverse = true;
            }
        }
    }
    derives_vulkan && !is_reverse
}

fn is_pre_hwmap_software_pixel_filter(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "subtitles"
            | "ass"
            | "overlay"
            | "yadif"
            | "bwdif"
            | "scale"
            | "zscale"
            | "crop"
            | "pad"
            | "transpose"
            | "rotate"
            | "tonemap"
            | "lut3d"
            | "drawtext"
    )
}

fn format_args_includes_vaapi(args: Option<&str>) -> bool {
    let Some(a) = args else {
        return false;
    };
    for (idx, part) in split_filter_args(a).into_iter().enumerate() {
        let trimmed = part.trim();
        let pix_list = if let Some(rest) = trimmed.strip_prefix("pix_fmts=") {
            rest
        } else if idx == 0 && !trimmed.contains('=') {
            trimmed
        } else {
            continue;
        };
        if pix_list
            .split('|')
            .any(|tok| tok.trim().eq_ignore_ascii_case("vaapi"))
        {
            return true;
        }
    }
    false
}

fn hwupload_targets_vaapi(args: Option<&str>, filter_hw_device_is_vaapi: bool) -> bool {
    if let Some(a) = args {
        for part in split_filter_args(a) {
            if let Some((k, v)) = part.trim().split_once('=') {
                if k.trim().eq_ignore_ascii_case("derive_device") {
                    return v.trim().eq_ignore_ascii_case("vaapi");
                }
            }
        }
    }
    filter_hw_device_is_vaapi
}

fn is_ffmpeg_falsy(val: &str) -> bool {
    matches!(
        val.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    )
}

fn optimize_vulkan_tonemap_filtergraph_with_input_state(
    graph: &str,
    input_is_vaapi_frames: bool,
    filter_hw_device_is_vaapi: bool,
) -> Option<String> {
    let chains = split_unquoted(graph, b';');
    if chains.len() != 1 {
        return None;
    }

    let raw_nodes = split_unquoted(chains[0], b',');
    let nodes: Vec<DetailedFilterNode<'_>> = raw_nodes
        .iter()
        .filter_map(|raw| parse_detailed_filter_node(raw))
        .collect();
    if nodes.len() < 2 {
        return None;
    }

    let hwmap_idx = nodes.iter().position(|n| {
        n.name.eq_ignore_ascii_case("hwmap") && n.args.is_some_and(hwmap_derives_vulkan_forward)
    })?;
    let placebo_idx = hwmap_idx + 1;
    let placebo = nodes.get(placebo_idx)?;
    if !placebo.name.eq_ignore_ascii_case("libplacebo") {
        return None;
    }

    // Verify frames entering `hwmap=derive_device=vulkan` are guaranteed to be `AV_PIX_FMT_VAAPI`.
    let mut current_is_vaapi = input_is_vaapi_frames;
    for node in &nodes[..hwmap_idx] {
        let lower = node.name.to_ascii_lowercase();
        if lower == "scale_vaapi" || lower == "hwmap" || lower == "hwupload_cuda" {
            return None;
        }
        if lower == "hwdownload" {
            current_is_vaapi = false;
        } else if lower == "hwupload" {
            if hwupload_targets_vaapi(node.args, filter_hw_device_is_vaapi) {
                current_is_vaapi = true;
            } else {
                return None;
            }
        } else if lower == "format" {
            if !format_args_includes_vaapi(node.args) {
                current_is_vaapi = false;
            }
        } else if is_pre_hwmap_software_pixel_filter(&lower) {
            current_is_vaapi = false;
        } else if let Some(hw) = hwaccel_from_filter_name(&lower) {
            if hw != HwAccel::Vaapi {
                return None;
            }
        }
    }
    if !current_is_vaapi {
        return None;
    }

    // Bail if any subtitle, overlay, crop, pad, transpose, rotate, or deinterlace filter appears after libplacebo.
    if nodes[placebo_idx + 1..]
        .iter()
        .any(|n| is_forbidden_post_placebo_filter(&n.name.to_ascii_lowercase()))
    {
        return None;
    }

    let placebo_args = placebo.args?;
    let mut has_tonemapping = false;
    let mut placebo_w: Option<&str> = None;
    let mut placebo_h: Option<&str> = None;

    for part in split_filter_args(placebo_args) {
        let Some((k, v)) = part.trim().split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        match key.as_str() {
            "tonemapping" if !val.is_empty() => has_tonemapping = true,
            "crop_x" | "crop_y" | "crop_w" | "crop_h" | "pos_x" | "pos_y" | "pos_w" | "pos_h"
            | "pad_crop_ratio" => return None,
            "fit_mode" => {
                if !matches!(val.to_ascii_lowercase().as_str(), "fill" | "0") {
                    return None;
                }
            }
            "normalize_sar" | "reset_sar" => {
                if !is_ffmpeg_falsy(val) {
                    return None;
                }
            }
            "force_original_aspect_ratio" => {
                if !matches!(val.to_ascii_lowercase().as_str(), "disable" | "0") {
                    return None;
                }
            }
            "force_divisible_by" => {
                if val != "1" {
                    return None;
                }
            }
            "w" => placebo_w = Some(val),
            "h" => placebo_h = Some(val),
            _ => {}
        }
    }

    if !has_tonemapping {
        return None;
    }

    // Pattern A: libplacebo itself specifies safe w/h dimensions.
    if let (Some(w), Some(h)) = (placebo_w, placebo_h) {
        if !is_valid_pre_scale_dims(w, h) {
            return None;
        }
        let mut out = Vec::with_capacity(nodes.len() + 1);
        for (idx, node) in nodes.iter().enumerate() {
            if idx == hwmap_idx {
                out.push(format!(
                    "{}scale_vaapi=w={w}:h={h}:format=p010",
                    node.leading_pads
                ));
                out.push(format_filter_node(
                    "",
                    node.name,
                    node.instance,
                    node.args,
                    node.trailing_pads,
                ));
            } else {
                out.push(node.raw.to_string());
            }
        }
        return Some(out.join(","));
    }

    // Pattern B: libplacebo has no w/h and is immediately followed by scale_vulkan=w=W:h=H[:format=F...].
    if placebo_w.is_some() || placebo_h.is_some() {
        return None;
    }
    let scale_vk_idx = placebo_idx + 1;
    let scale_vk = nodes.get(scale_vk_idx)?;
    if !scale_vk.name.eq_ignore_ascii_case("scale_vulkan") {
        return None;
    }
    let scale_vk_args = scale_vk.args?;
    let mut vk_w: Option<&str> = None;
    let mut vk_h: Option<&str> = None;
    let mut vk_format: Option<&str> = None;
    let mut extra_kept: Vec<String> = Vec::new();

    for (idx, part) in split_filter_args(scale_vk_args).into_iter().enumerate() {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            match key.as_str() {
                "w" | "width" => vk_w = Some(val),
                "h" | "height" => vk_h = Some(val),
                "format" => vk_format = Some(val),
                "scaler" => {}
                "debayer" => return None,
                "out_range" | "extra_hw_frames" => extra_kept.push(format!("{key}={val}")),
                _ => return None,
            }
        } else if idx == 0 {
            vk_w = Some(trimmed);
        } else if idx == 1 {
            vk_h = Some(trimmed);
        } else {
            return None;
        }
    }

    let (w, h) = (vk_w?, vk_h?);
    if !is_valid_pre_scale_dims(w, h) {
        return None;
    }

    let mut simplified_vk_args = Vec::new();
    if let Some(fmt) = vk_format {
        simplified_vk_args.push(format!("format={fmt}"));
    }
    simplified_vk_args.extend(extra_kept);

    let mut out = Vec::with_capacity(nodes.len() + 1);
    for (idx, node) in nodes.iter().enumerate() {
        if idx == hwmap_idx {
            out.push(format!(
                "{}scale_vaapi=w={w}:h={h}:format=p010",
                node.leading_pads
            ));
            out.push(format_filter_node(
                "",
                node.name,
                node.instance,
                node.args,
                node.trailing_pads,
            ));
        } else if idx == scale_vk_idx {
            if !simplified_vk_args.is_empty() {
                let joined = simplified_vk_args.join(":");
                out.push(format_filter_node(
                    node.leading_pads,
                    "scale_vulkan",
                    node.instance,
                    Some(&joined),
                    node.trailing_pads,
                ));
            } else if !node.trailing_pads.is_empty() {
                if let Some(prev) = out.last_mut() {
                    prev.push_str(node.trailing_pads);
                }
            }
        } else {
            out.push(node.raw.to_string());
        }
    }

    Some(out.join(","))
}

/// Optimizes linear VA-API -> Vulkan `libplacebo` HDR tonemap filtergraphs by pre-scaling
/// on fixed-function `scale_vaapi` (preserving 10-bit `p010` precision) BEFORE deriving Vulkan
/// frames for `libplacebo`.
///
/// Returns `None` whenever the graph is multi-branch (`;`), already pre-scales with `scale_vaapi`,
/// downloads frames or runs software pixel filters before `hwmap` without a subsequent VA-API
/// `hwupload`, performs post-tonemap geometry/subtitle/deinterlace operations, or does not match a
/// verified safe downscale pattern.
pub fn optimize_vulkan_tonemap_filtergraph(graph: &str) -> Option<String> {
    optimize_vulkan_tonemap_filtergraph_with_input_state(graph, true, true)
}

fn is_linear_video_filter_flag(flag: &str) -> bool {
    let base = base_option_name(flag);
    base == "-vf"
        || (base == "-filter" && option_stream_specifier(flag).is_some_and(spec_targets_video))
}

#[derive(Debug, Clone, Copy)]
struct VaapiVulkanCommandState {
    input_is_vaapi_frames: bool,
    filter_hw_device_is_vaapi: bool,
}

fn analyze_vaapi_vulkan_command<S: AsRef<str>>(args: &[S]) -> Option<VaapiVulkanCommandState> {
    let cap = required_capability(args);
    if !(cap.required_hwaccels.contains(&HwAccel::Vaapi)
        && cap.required_hwaccels.contains(&HwAccel::Vulkan))
    {
        return None;
    }
    if cap.required_hwaccels.contains(&HwAccel::Qsv)
        || cap.required_hwaccels.contains(&HwAccel::Cuda)
    {
        return None;
    }

    let mut has_vaapi_init = false;
    let mut has_vaapi_device_flag = false;
    let mut vaapi_device_names: Vec<String> = Vec::new();
    let mut non_vaapi_device_names: Vec<String> = Vec::new();
    let mut last_init_hw_type: Option<HwAccel> = None;
    let mut filter_hw_device: Option<String> = None;

    let mut cur_input_hwaccel_vaapi = false;
    let mut cur_input_hwaccel_out_vaapi = false;
    let mut primary_input_is_vaapi = false;
    let mut input_count = 0usize;

    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_ref();
        if arg == "--" {
            break;
        }
        let next = args.get(i + 1).map(AsRef::as_ref);
        let base_arg = base_option_name(arg);
        if base_arg == "-vaapi_device" {
            has_vaapi_device_flag = true;
            last_init_hw_type = Some(HwAccel::Vaapi);
            i += 2;
            continue;
        } else if base_arg == "-init_hw_device" {
            if let Some(spec) = next {
                let (hw_opt, _) = parse_init_hw_device(spec);
                last_init_hw_type = hw_opt;
                match hw_opt {
                    Some(HwAccel::Vaapi) => {
                        has_vaapi_init = true;
                        if let Some(name) = parse_init_hw_device_name(spec) {
                            push_unique(&mut vaapi_device_names, name.to_string());
                        }
                    }
                    Some(_) => {
                        if let Some(name) = parse_init_hw_device_name(spec) {
                            push_unique(&mut non_vaapi_device_names, name.to_string());
                        }
                    }
                    None => {}
                }
                i += 2;
                continue;
            }
        } else if base_arg == "-filter_hw_device" {
            if let Some(val) = next {
                filter_hw_device = Some(val.to_string());
                i += 2;
                continue;
            }
        } else if is_hwaccel_flag(arg) {
            if let Some(val) = next {
                cur_input_hwaccel_vaapi = parse_hwaccel_name(val) == Some(HwAccel::Vaapi);
                i += 2;
                continue;
            }
        } else if is_hwaccel_output_format_flag(arg) {
            if let Some(val) = next {
                cur_input_hwaccel_out_vaapi = parse_hwaccel_name(val) == Some(HwAccel::Vaapi);
                i += 2;
                continue;
            }
        } else if base_arg == "-i" {
            if input_count == 0 {
                primary_input_is_vaapi = cur_input_hwaccel_vaapi && cur_input_hwaccel_out_vaapi;
            }
            input_count += 1;
            cur_input_hwaccel_vaapi = false;
            cur_input_hwaccel_out_vaapi = false;
            i += 2;
            continue;
        } else if option_takes_value(arg) {
            i += 2;
            continue;
        }
        i += 1;
    }

    if input_count == 0 {
        primary_input_is_vaapi = cur_input_hwaccel_vaapi && cur_input_hwaccel_out_vaapi;
    }

    if !(has_vaapi_init || has_vaapi_device_flag || primary_input_is_vaapi) {
        return None;
    }

    let filter_hw_device_is_vaapi = match filter_hw_device.as_deref() {
        Some(dev) => {
            if non_vaapi_device_names.iter().any(|n| n == dev) {
                false
            } else if vaapi_device_names.iter().any(|n| n == dev) {
                true
            } else {
                (has_vaapi_init || has_vaapi_device_flag) && dev.eq_ignore_ascii_case("vaapi")
            }
        }
        None => last_init_hw_type == Some(HwAccel::Vaapi),
    };

    Some(VaapiVulkanCommandState {
        input_is_vaapi_frames: primary_input_is_vaapi,
        filter_hw_device_is_vaapi,
    })
}

/// Applies [`optimize_vulkan_tonemap_filtergraph`] to `-vf` / `-filter:v` / `-filter:v:*` values
/// when the `ffmpeg` command proves `AV_PIX_FMT_VAAPI` frames enter `hwmap=derive_device=vulkan`
/// (without QSV/CUDA frames).
pub fn optimize_vulkan_tonemap_args<S: AsRef<str>>(args: &[S]) -> Vec<String> {
    let Some(state) = analyze_vaapi_vulkan_command(args) else {
        return args.iter().map(|s| s.as_ref().to_string()).collect();
    };

    let mut out = Vec::with_capacity(args.len());
    let mut i = 0usize;
    let mut after_double_dash = false;

    while i < args.len() {
        let arg = args[i].as_ref();
        out.push(arg.to_string());
        if after_double_dash {
            i += 1;
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            i += 1;
            continue;
        }

        if is_linear_video_filter_flag(arg) {
            if let Some(val) = args.get(i + 1).map(AsRef::as_ref) {
                match optimize_vulkan_tonemap_filtergraph_with_input_state(
                    val,
                    state.input_is_vaapi_frames,
                    state.filter_hw_device_is_vaapi,
                ) {
                    Some(opt) => out.push(opt),
                    None => out.push(val.to_string()),
                }
                i += 2;
                continue;
            }
        } else if option_takes_value(arg) {
            if let Some(val) = args.get(i + 1).map(AsRef::as_ref) {
                out.push(val.to_string());
                i += 2;
                continue;
            }
        }

        i += 1;
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_s(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn table_driven_probe_detection() {
        let cases: &[(&str, &[&str], bool)] = &[
            ("empty args", &[], true),
            ("version", &["-version"], true),
            ("hide_banner encoders", &["-hide_banner", "-encoders"], true),
            ("decoders", &["-decoders"], true),
            ("hwaccels", &["-hwaccels"], true),
            ("filters", &["-filters"], true),
            ("help topic", &["-h", "encoder=h264_vaapi"], true),
            ("buildconf", &["-buildconf"], true),
            ("init_hw_device list", &["-init_hw_device", "list"], true),
            ("no input", &["-f", "null", "-"], true),
            (
                "version even with input",
                &["-i", "/media/a.mkv", "-version"],
                true,
            ),
            (
                "real transcode with lavfi synthetic input (parity test)",
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=640x360:rate=24",
                    "-t",
                    "2",
                    "-c:v",
                    "h264_vaapi",
                    "/var/cache/jellyfin/transcodes/parity.mp4",
                ],
                false,
            ),
            (
                "metadata value looks like probe flag",
                &[
                    "-i",
                    "/srv/media/movie.mkv",
                    "-metadata",
                    "title=-version",
                    "-c:v",
                    "libx264",
                    "out.m3u8",
                ],
                false,
            ),
            (
                "input path starts with dash-h",
                &["-i", "-h", "-c:v", "libx264", "out.m3u8"],
                false,
            ),
        ];

        for (name, args, expected) in cases {
            assert_eq!(is_probe(args), *expected, "case '{name}'");
        }
    }

    #[test]
    fn parses_unicode_in_bracketed_filter_arguments() {
        let filter = "subtitles=f=/srv/media/[日本語]ep1.ass[out]";
        assert_eq!(
            parse_filter_node(filter),
            Some(("subtitles", Some("f=/srv/media/[日本語]ep1.ass")))
        );
        let cap = required_capability(&["-vf", filter, "-c:v", "libx264"]);
        assert!(cap.is_software_only());
    }

    #[test]
    fn trailing_stream_copy_does_not_clobber_video_encoder() {
        let cap = required_capability(&[
            "-hwaccel",
            "vaapi",
            "-i",
            "/srv/media/movie.mkv",
            "-c:v:0",
            "h264_vaapi",
            "-c:v:1",
            "copy",
            "out.m3u8",
        ]);
        assert_eq!(cap.required_encoder(), Some("h264_vaapi"));
        assert_eq!(cap.hwaccel, Some(HwAccel::Vaapi));
    }

    #[test]
    fn table_driven_real_jellyfin_capabilities() {
        // 1. Intel/AMD VA-API HLS transcode
        let vaapi_args = vec_s(&[
            "-analyzeduration", "200M", "-probesize", "1G",
            "-init_hw_device", "vaapi=va:/dev/dri/renderD128,driver=iHD",
            "-filter_hw_device", "va",
            "-hwaccel", "vaapi",
            "-hwaccel_output_format", "vaapi",
            "-i", "file:/srv/media/movies/4k.mkv",
            "-vf", "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709,scale_vaapi=w=1920:h=1080:format=nv12:extra_hw_frames=24",
            "-codec:v:0", "h264_vaapi",
            "-codec:a:0", "aac",
            "/var/cache/jellyfin/transcodes/seg.m3u8",
        ]);
        let vaapi_cap = required_capability(&vaapi_args);
        assert_eq!(vaapi_cap.hwaccel, Some(HwAccel::Vaapi));
        assert_eq!(vaapi_cap.required_hwaccels, vec![HwAccel::Vaapi]);
        assert_eq!(vaapi_cap.encoder.as_deref(), Some("h264_vaapi"));
        assert_eq!(vaapi_cap.filters, vec!["scale_vaapi"]);
        assert_eq!(vaapi_cap.render_nodes, vec!["/dev/dri/renderD128"]);

        // 2. Intel QSV derived from VA-API + OpenCL HDR tonemapping (mixed hardware!)
        let qsv_mixed_args = vec_s(&[
            "-init_hw_device", "vaapi=va:/dev/dri/renderD128,driver=iHD",
            "-init_hw_device", "qsv=qs@va",
            "-init_hw_device", "opencl=ocl@va",
            "-filter_hw_device", "qs",
            "-hwaccel", "qsv",
            "-hwaccel_output_format", "qsv",
            "-c:v", "hevc_qsv",
            "-i", "file:/srv/media/hdr.mkv",
            "-vf", "vpp_qsv=format=p010,hwmap=derive_device=opencl,tonemap_opencl=format=nv12:p=bt709:t=bt709:m=bt709:tonemap=bt2390,hwmap=derive_device=qsv:reverse=1,format=qsv",
            "-codec:v:0", "hevc_qsv",
            "/var/cache/jellyfin/transcodes/out.m3u8",
        ]);
        let qsv_cap = required_capability(&qsv_mixed_args);
        assert_eq!(qsv_cap.hwaccel, Some(HwAccel::Qsv));
        assert!(qsv_cap.required_hwaccels.contains(&HwAccel::Vaapi));
        assert!(qsv_cap.required_hwaccels.contains(&HwAccel::Qsv));
        assert!(qsv_cap.required_hwaccels.contains(&HwAccel::OpenCl));
        assert_eq!(qsv_cap.encoder.as_deref(), Some("hevc_qsv"));
        assert!(qsv_cap.filters.contains(&"vpp_qsv".to_string()));
        assert!(qsv_cap.filters.contains(&"tonemap_opencl".to_string()));
        assert_eq!(qsv_cap.render_nodes, vec!["/dev/dri/renderD128"]);

        // 3. NVIDIA NVENC + CUVID decode + CUDA scaling
        let nvenc_args = vec_s(&[
            "-init_hw_device",
            "cuda=cu:0",
            "-filter_hw_device",
            "cu",
            "-hwaccel",
            "cuda",
            "-hwaccel_output_format",
            "cuda",
            "-c:v",
            "hevc_cuvid",
            "-i",
            "file:/srv/media/movie.mkv",
            "-vf",
            "scale_cuda=1920:1080:format=nv12",
            "-codec:v:0",
            "h264_nvenc",
            "/var/cache/jellyfin/transcodes/nv.m3u8",
        ]);
        let nvenc_cap = required_capability(&nvenc_args);
        assert_eq!(nvenc_cap.hwaccel, Some(HwAccel::Cuda));
        assert_eq!(nvenc_cap.required_hwaccels, vec![HwAccel::Cuda]);
        assert_eq!(nvenc_cap.encoder.as_deref(), Some("h264_nvenc"));
        assert_eq!(nvenc_cap.filters, vec!["scale_cuda"]);
        assert!(nvenc_cap.render_nodes.is_empty());

        // 4. Software transcode with subtitle burn-in whose path contains hw keywords & renderD128
        let sw_sub_args = vec_s(&[
            "-i", "file:/srv/media/vaapi_cuda_qsv/renderD128_demo.mkv",
            "-vf", "scale=1280:720,subtitles=filename='/var/cache/jellyfin/subtitles/vaapi_qsv_cuda_renderD128.ass':fontsdir='/var/cache/jellyfin/fonts'",
            "-codec:v:0", "libx264",
            "-preset", "veryfast",
            "/var/cache/jellyfin/transcodes/sw.m3u8",
        ]);
        let sw_cap = required_capability(&sw_sub_args);
        assert_eq!(sw_cap.hwaccel, None);
        assert!(sw_cap.required_hwaccels.is_empty());
        assert_eq!(sw_cap.encoder.as_deref(), Some("libx264"));
        assert!(sw_cap.filters.is_empty());
        assert!(sw_cap.render_nodes.is_empty());
        assert!(sw_cap.is_software_only());

        // 5. Mixed VA-API decode/scale + software subtitle burn-in + VA-API encode
        let vaapi_sub_args = vec_s(&[
            "-vaapi_device", "/dev/dri/renderD128",
            "-hwaccel", "vaapi",
            "-hwaccel_output_format", "vaapi",
            "-i", "file:/srv/media/anime.mkv",
            "-filter_complex",
            "[0:v]scale_vaapi=w=1920:h=1080:format=nv12,hwdownload,format=nv12,subtitles=filename='/var/cache/jellyfin/subtitles/cuda_ep01\\,v2.ass',format=nv12,hwupload[out]",
            "-map", "[out]",
            "-c:v", "hevc_vaapi",
            "/var/cache/jellyfin/transcodes/sub.m3u8",
        ]);
        let vaapi_sub_cap = required_capability(&vaapi_sub_args);
        assert_eq!(vaapi_sub_cap.hwaccel, Some(HwAccel::Vaapi));
        assert_eq!(vaapi_sub_cap.required_hwaccels, vec![HwAccel::Vaapi]);
        assert_eq!(vaapi_sub_cap.encoder.as_deref(), Some("hevc_vaapi"));
        assert_eq!(vaapi_sub_cap.filters, vec!["scale_vaapi"]);
        assert_eq!(vaapi_sub_cap.render_nodes, vec!["/dev/dri/renderD128"]);

        // 6. Hardware decode (cuvid) -> software encode (libx264): input decoder must NOT overwrite output encoder
        let mixed_dec_enc = vec_s(&[
            "-c:v",
            "hevc_cuvid",
            "-i",
            "/srv/media/clip.mkv",
            "-c:v",
            "libx264",
            "/var/cache/jellyfin/transcodes/out.m3u8",
        ]);
        let mixed_cap = required_capability(&mixed_dec_enc);
        assert_eq!(mixed_cap.encoder.as_deref(), Some("libx264"));
        assert_eq!(mixed_cap.hwaccel, Some(HwAccel::Cuda));
        assert_eq!(mixed_cap.required_hwaccels, vec![HwAccel::Cuda]);

        // 7. Remux / stream copy
        let remux = vec_s(&[
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "copy",
            "-c:a",
            "aac",
            "/var/cache/jellyfin/transcodes/remux.m3u8",
        ]);
        let remux_cap = required_capability(&remux);
        assert_eq!(remux_cap.encoder.as_deref(), Some("copy"));
        assert_eq!(remux_cap.required_encoder(), None);
        assert!(remux_cap.is_software_only());

        // 8. Unquoted backslash-escaped Jellyfin subtitle path with commas/brackets/hw names
        let escaped_sub = vec_s(&[
            "-i",
            "/srv/media/Show/ep1.mkv",
            "-vf",
            r"scale=1280:720,subtitles=f=/var/cache/jellyfin/subtitles/Show\, \[1080p\]_vaapi_qsv_cuda.ass:fontsdir=/var/cache/jellyfin/fonts",
            "-c:v",
            "libx264",
            "/var/cache/jellyfin/transcodes/sub_esc.m3u8",
        ]);
        let escaped_sub_cap = required_capability(&escaped_sub);
        assert!(escaped_sub_cap.is_software_only());
        assert_eq!(escaped_sub_cap.encoder.as_deref(), Some("libx264"));
        assert!(escaped_sub_cap.filters.is_empty());
    }

    #[test]
    fn exact_token_boundary_render_node_replacement() {
        let args = vec_s(&[
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128,driver=iHD",
            "-init_hw_device",
            "vaapi=va2:/dev/dri/renderD1280,driver=iHD",
            "-init_hw_device",
            "qsv=qs@va",
            "-vaapi_device",
            "/dev/dri/renderD128",
            "-hwaccel_device",
            "/dev/dri/renderD128",
            "-hwaccel_device:v:0",
            "/dev/dri/renderD1280",
            "-i",
            "/srv/media/dev/dri/renderD128/movie.mkv",
            "-vf",
            "subtitles=filename='/tmp/dev/dri/renderD128.ass',scale_vaapi=format=nv12",
            "-metadata",
            "comment=/dev/dri/renderD128",
            "-c:v",
            "h264_vaapi",
            "/var/cache/jellyfin/transcodes/dev/dri/renderD128.m3u8",
        ]);

        let rewritten = rewrite_render_node(&args, "/dev/dri/renderD128", "/dev/dri/renderD129");
        assert_eq!(rewritten[1], "vaapi=va:/dev/dri/renderD129,driver=iHD");
        // Prefix-colliding renderD1280 MUST NOT be corrupted to renderD1290!
        assert_eq!(rewritten[3], "vaapi=va2:/dev/dri/renderD1280,driver=iHD");
        assert_eq!(rewritten[5], "qsv=qs@va");
        assert_eq!(rewritten[7], "/dev/dri/renderD129");
        assert_eq!(rewritten[9], "/dev/dri/renderD129");
        assert_eq!(rewritten[11], "/dev/dri/renderD1280");
        // Non-device paths (input, subtitle filter, metadata, output) MUST stay byte-identical!
        assert_eq!(rewritten[13], "/srv/media/dev/dri/renderD128/movie.mkv");
        assert_eq!(
            rewritten[15],
            "subtitles=filename='/tmp/dev/dri/renderD128.ass',scale_vaapi=format=nv12"
        );
        assert_eq!(rewritten[17], "comment=/dev/dri/renderD128");
        assert_eq!(
            rewritten[20],
            "/var/cache/jellyfin/transcodes/dev/dri/renderD128.m3u8"
        );

        // rewrite_any_render_node rewrites BOTH renderD128 and renderD1280 in device slots only
        let any_rewritten = rewrite_any_render_node(&args, "/dev/dri/renderD130");
        assert_eq!(any_rewritten[1], "vaapi=va:/dev/dri/renderD130,driver=iHD");
        assert_eq!(any_rewritten[3], "vaapi=va2:/dev/dri/renderD130,driver=iHD");
        assert_eq!(any_rewritten[7], "/dev/dri/renderD130");
        assert_eq!(any_rewritten[9], "/dev/dri/renderD130");
        assert_eq!(any_rewritten[11], "/dev/dri/renderD130");
        assert_eq!(any_rewritten[13], "/srv/media/dev/dri/renderD128/movie.mkv");
        assert_eq!(
            any_rewritten[15],
            "subtitles=filename='/tmp/dev/dri/renderD128.ass',scale_vaapi=format=nv12"
        );
    }

    #[test]
    fn has_network_input_detects_remote_and_nested_protocols_without_false_positives() {
        let positive_cases: &[(&str, &[&str])] = &[
            (
                "http input",
                &["-i", "http://example.com/live.m3u8", "out.ts"],
            ),
            (
                "https input",
                &["-i", "https://example.com/live.m3u8", "out.ts"],
            ),
            (
                "uppercase HTTP",
                &["-i", "HTTP://EXAMPLE.COM/live.m3u8", "out.ts"],
            ),
            (
                "rtsp input",
                &["-i", "rtsp://192.168.1.10:554/stream", "out.ts"],
            ),
            (
                "rtsps input",
                &["-i", "rtsps://192.168.1.10:322/stream", "out.ts"],
            ),
            (
                "rtmp input",
                &["-i", "rtmp://live.example.com/app/key", "out.ts"],
            ),
            (
                "rtmps input",
                &["-i", "rtmps://live.example.com/app/key", "out.ts"],
            ),
            (
                "rtmpt input",
                &["-i", "rtmpt://live.example.com/app/key", "out.ts"],
            ),
            ("rtp input", &["-i", "rtp://239.0.0.1:5004", "out.ts"]),
            ("udp input", &["-i", "udp://239.0.0.1:1234", "out.ts"]),
            ("tcp input", &["-i", "tcp://10.0.0.1:8080", "out.ts"]),
            ("tls input", &["-i", "tls://10.0.0.1:8443", "out.ts"]),
            ("srt input", &["-i", "srt://10.0.0.1:9000", "out.ts"]),
            ("mms input", &["-i", "mms://example.com/stream", "out.ts"]),
            ("mmsh input", &["-i", "mmsh://example.com/stream", "out.ts"]),
            ("mmst input", &["-i", "mmst://example.com/stream", "out.ts"]),
            (
                "ftp input",
                &["-i", "ftp://files.example.com/a.mkv", "out.ts"],
            ),
            (
                "ftps input",
                &["-i", "ftps://files.example.com/a.mkv", "out.ts"],
            ),
            (
                "sftp input",
                &["-i", "sftp://files.example.com/a.mkv", "out.ts"],
            ),
            (
                "smb input",
                &["-i", "smb://nas.local/media/a.mkv", "out.ts"],
            ),
            (
                "nfs input",
                &["-i", "nfs://nas.local/export/a.mkv", "out.ts"],
            ),
            (
                "dav input",
                &["-i", "dav://cloud.example.com/a.mkv", "out.ts"],
            ),
            (
                "davs input",
                &["-i", "davs://cloud.example.com/a.mkv", "out.ts"],
            ),
            ("gopher input", &["-i", "gopher://127.0.0.1:70/1", "out.ts"]),
            (
                "icecast input",
                &["-i", "icecast://radio.example.com:8000/a", "out.ts"],
            ),
            ("sctp input", &["-i", "sctp://10.0.0.1:5000", "out.ts"]),
            (
                "unix uri input",
                &["-i", "unix:///run/aetherflow/runner.sock", "out.ts"],
            ),
            (
                "unix single-colon input",
                &["-i", "unix:/run/aetherflow/runner.sock", "out.ts"],
            ),
            (
                "tcp single-colon input",
                &["-i", "tcp:127.0.0.1:8080", "out.ts"],
            ),
            (
                "hls+http compound",
                &["-i", "hls+http://example.com/master.m3u8", "out.ts"],
            ),
            (
                "hls+https compound",
                &["-i", "hls+https://example.com/master.m3u8", "out.ts"],
            ),
            (
                "async wrapper",
                &["-i", "async:http://example.com/a.mkv", "out.ts"],
            ),
            (
                "cache wrapper",
                &["-i", "cache:https://example.com/a.mkv", "out.ts"],
            ),
            (
                "crypto wrapper",
                &["-i", "crypto:http://example.com/seg.ts", "out.ts"],
            ),
            (
                "crypto+http compound",
                &["-i", "crypto+http://example.com/seg.ts", "out.ts"],
            ),
            (
                "subfile wrapper",
                &["-i", "subfile:http://example.com/a.mkv", "out.ts"],
            ),
            (
                "subfile with inline options",
                &[
                    "-i",
                    "subfile,,start,0,end,1024,,:http://169.254.169.254/latest",
                    "out.ts",
                ],
            ),
            (
                "concat with remote tail",
                &[
                    "-i",
                    "concat:/srv/media/1.ts|http://example.com/2.ts",
                    "out.ts",
                ],
            ),
            (
                "multi-layer nested wrapper",
                &[
                    "-i",
                    "async:cache:crypto:https://example.com/seg.ts",
                    "out.ts",
                ],
            ),
            (
                "excessive wrapper nesting fails closed",
                &[
                    "-i",
                    "async:async:async:async:async:async:async:async:file:/srv/a.mkv",
                    "out.ts",
                ],
            ),
            (
                "second input is remote",
                &[
                    "-i",
                    "/srv/media/a.mkv",
                    "-i",
                    "https://example.com/sub.vtt",
                    "out.m3u8",
                ],
            ),
            (
                "positional network output",
                &[
                    "-i",
                    "/srv/media/a.mkv",
                    "-f",
                    "mpegts",
                    "udp://10.0.0.1:1234",
                ],
            ),
            (
                "positional network output after --",
                &["-i", "/srv/media/a.mkv", "--", "http://evil.test/exfil"],
            ),
            (
                "tee muxer network output",
                &[
                    "-i",
                    "/srv/media/a.mkv",
                    "-f",
                    "tee",
                    "[f=mpegts]udp://10.0.0.1:1234|[f=mpegts]/tmp/local.ts",
                ],
            ),
            (
                "progress URL exfil",
                &[
                    "-i",
                    "/srv/media/a.mkv",
                    "-progress",
                    "http://169.254.169.254/p",
                    "out.ts",
                ],
            ),
            (
                "http_proxy flag",
                &[
                    "-http_proxy",
                    "http://127.0.0.1:8080",
                    "-i",
                    "/srv/media/a.mkv",
                    "out.ts",
                ],
            ),
            (
                "lavfi movie filter SSRF",
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    r"movie=http\://169.254.169.254/latest",
                    "out.ts",
                ],
            ),
            (
                "vf movie quoted URL with query params",
                &[
                    "-i",
                    "/srv/media/a.mkv",
                    "-vf",
                    "movie='https://evil.test/a.mp4?token=abc'",
                    "out.ts",
                ],
            ),
            (
                "filter_complex amovie filename URL",
                &[
                    "-i",
                    "/srv/media/a.mkv",
                    "-filter_complex",
                    "amovie=filename='http://evil.test/a.mp3'[a]",
                    "out.ts",
                ],
            ),
            (
                "vf subtitles URL",
                &[
                    "-i",
                    "/srv/media/a.mkv",
                    "-vf",
                    r"subtitles=https\://evil.test/s.srt",
                    "out.ts",
                ],
            ),
            (
                "vf zmq network filter",
                &[
                    "-i",
                    "/srv/media/a.mkv",
                    "-vf",
                    r"zmq=b=tcp\://127.0.0.1\:5555",
                    "out.ts",
                ],
            ),
            (
                "caller protocol_whitelist includes http",
                &[
                    "-protocol_whitelist",
                    "file,http,https,tcp,tls,crypto",
                    "-i",
                    "/srv/media/playlist.m3u8",
                    "out.ts",
                ],
            ),
            (
                "caller protocol_whitelist includes unix",
                &[
                    "-protocol_whitelist",
                    "file,unix",
                    "-i",
                    "/srv/media/a.mkv",
                    "out.ts",
                ],
            ),
            (
                "caller protocol_whitelist all",
                &[
                    "-protocol_whitelist",
                    "all",
                    "-i",
                    "/srv/media/a.mkv",
                    "out.ts",
                ],
            ),
            (
                "caller protocol_whitelist empty",
                &[
                    "-protocol_whitelist",
                    "",
                    "-i",
                    "/srv/media/a.mkv",
                    "out.ts",
                ],
            ),
            (
                "caller protocol_whitelist dangling",
                &["-i", "/srv/media/a.mkv", "out.ts", "-protocol_whitelist"],
            ),
        ];

        for (name, args) in positive_cases {
            let owned = vec_s(args);
            assert!(
                has_network_input(&owned),
                "expected has_network_input=true for case '{name}': {args:?}"
            );
            assert!(
                validate_worker_args(&owned).is_err(),
                "expected validate_worker_args=Err for case '{name}': {args:?}"
            );
        }

        let negative_cases: &[(&str, &[&str])] = &[
            ("local path", &["-i", "/srv/media/movies/4k.mkv", "-c:v", "h264_vaapi", "out.m3u8"]),
            ("file single colon", &["-i", "file:/srv/media/movies/4k.mkv", "out.m3u8"]),
            ("file triple slash", &["-i", "file:///srv/media/movies/4k.mkv", "out.m3u8"]),
            ("file localhost", &["-i", "file://localhost/srv/media/movies/4k.mkv", "out.m3u8"]),
            ("local path with colon", &["-i", "/media/Movie: Part 1.mkv", "out.m3u8"]),
            ("file prefix with colon", &["-i", "file:/media/Movie: Part 1.mkv", "out.m3u8"]),
            ("relative filename with colon", &["-i", "Movie: Part 1.mkv", "out.m3u8"]),
            (
                "timestamps and seek flags",
                &["-ss", "00:01:23.456", "-i", "/srv/media/a.mkv", "-to", "00:05:00", "out.m3u8"],
            ),
            ("pipe input and output", &["-i", "pipe:0", "-c:v", "libx264", "pipe:1"]),
            ("dash stdin and stdout", &["-i", "-", "-c:v", "libx264", "-"]),
            ("fd input and output", &["-i", "fd:0", "-c:v", "libx264", "fd:1"]),
            ("data URI", &["-i", "data:image/png;base64,iVBORw0KGgo=", "out.mp4"]),
            ("local subfile wrapper", &["-i", "subfile,,start,0,end,1024,,:/srv/media/a.mkv", "out.ts"]),
            ("local crypto wrapper", &["-i", "crypto:file:/srv/media/a.ts", "out.ts"]),
            ("local crypto+file compound", &["-i", "crypto+file:///srv/media/a.ts", "out.ts"]),
            ("local async/cache wrapper", &["-i", "async:cache:file:///srv/media/a.mkv", "out.ts"]),
            ("local concat wrapper", &["-i", "concat:/srv/media/1.ts|/srv/media/2.ts", "out.ts"]),
            (
                "lavfi parity testsrc2",
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=640x360:rate=24",
                    "-t",
                    "1",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/.af-parity.ts",
                ],
            ),
            (
                "URL in metadata value must not false-positive",
                &[
                    "-i",
                    "/srv/media/a.mkv",
                    "-metadata",
                    "comment=https://jellyfin.org",
                    "-metadata",
                    "title=http://movie",
                    "out.m3u8",
                ],
            ),
            (
                "local subtitle filter with colon in filename",
                &[
                    "-i",
                    "/srv/media/a.mkv",
                    "-vf",
                    "subtitles=filename='/var/cache/jellyfin/subtitles/Show: Episode 1.ass':fontsdir='/var/cache/jellyfin/fonts'",
                    "out.m3u8",
                ],
            ),
            (
                "drawtext literal URL watermark",
                &[
                    "-i",
                    "/srv/media/a.mkv",
                    "-vf",
                    "drawtext=text='https://example.com':fontfile=/usr/share/fonts/a.ttf",
                    "out.m3u8",
                ],
            ),
            (
                "bracketed local filename",
                &["-i", "/srv/media/a.mkv", "[SubGroup] Anime - 01.mkv"],
            ),
            (
                "local progress pipe",
                &["-i", "/srv/media/a.mkv", "-progress", "pipe:1", "out.m3u8"],
            ),
            (
                "caller local-only protocol_whitelist subset",
                &["-protocol_whitelist", "file,pipe", "-i", "/srv/media/a.mkv", "out.m3u8"],
            ),
            (
                "caller full local-only protocol_whitelist",
                &[
                    "-protocol_whitelist",
                    WORKER_LOCAL_PROTOCOL_WHITELIST,
                    "-i",
                    "/srv/media/a.mkv",
                    "out.m3u8",
                ],
            ),
        ];

        for (name, args) in negative_cases {
            let owned = vec_s(args);
            assert!(
                !has_network_input(&owned),
                "expected has_network_input=false for case '{name}': {args:?}"
            );
            assert!(
                validate_worker_args(&owned).is_ok(),
                "expected validate_worker_args=Ok for case '{name}': {args:?}"
            );
        }
    }

    #[test]
    fn inject_local_protocol_whitelist_covers_every_input_without_widening_caller_subset() {
        // Single input receives whitelist directly before `-i`.
        let single = inject_local_protocol_whitelist(&[
            "-hwaccel",
            "vaapi",
            "-i",
            "/srv/media/a.mkv",
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ]);
        assert_eq!(
            single,
            vec_s(&[
                "-hwaccel",
                "vaapi",
                "-protocol_whitelist",
                WORKER_LOCAL_PROTOCOL_WHITELIST,
                "-i",
                "/srv/media/a.mkv",
                "-c:v",
                "h264_vaapi",
                "out.m3u8",
            ])
        );

        // Multi-input: first input keeps caller's narrower local whitelist, second input gets default local whitelist.
        let multi = inject_local_protocol_whitelist(&[
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            "/srv/media/a.mkv",
            "-i",
            "/srv/media/sub.srt",
            "out.m3u8",
        ]);
        assert_eq!(
            multi,
            vec_s(&[
                "-protocol_whitelist",
                "file,pipe",
                "-i",
                "/srv/media/a.mkv",
                "-protocol_whitelist",
                WORKER_LOCAL_PROTOCOL_WHITELIST,
                "-i",
                "/srv/media/sub.srt",
                "out.m3u8",
            ])
        );

        // Metadata value literally "-i" does not trigger spurious injection.
        let meta = inject_local_protocol_whitelist(&[
            "-i",
            "/srv/media/a.mkv",
            "-metadata",
            "-i",
            "out.m3u8",
        ]);
        assert_eq!(
            meta,
            vec_s(&[
                "-protocol_whitelist",
                WORKER_LOCAL_PROTOCOL_WHITELIST,
                "-i",
                "/srv/media/a.mkv",
                "-metadata",
                "-i",
                "out.m3u8",
            ])
        );
    }

    #[test]
    fn required_capability_extracts_decoder_hw_decoder_and_vaapi_tonemap() {
        let av1_vaapi = required_capability(&[
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128",
            "-hwaccel",
            "vaapi",
            "-c:v",
            "AV1",
            "-i",
            "/srv/media/av1.mkv",
            "-vf",
            "tonemap_vaapi=format=nv12:p=bt709:t=bt709:m=bt709",
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ]);
        assert_eq!(av1_vaapi.decoder.as_deref(), Some("av1"));
        assert_eq!(av1_vaapi.required_hw_decoder(), Some("av1"));
        assert!(av1_vaapi.requires_vaapi_tonemap);

        let qsv_dec = required_capability(&[
            "-c:v",
            "mpeg2_qsv",
            "-i",
            "/srv/media/dvd.mpg",
            "-c:v",
            "h264_qsv",
            "out.m3u8",
        ]);
        assert_eq!(qsv_dec.decoder.as_deref(), Some("mpeg2_qsv"));
        assert_eq!(qsv_dec.required_hw_decoder(), Some("mpeg2video"));
        assert!(!qsv_dec.requires_vaapi_tonemap);

        // Explicit software decoder with HW encode does not require HW decode.
        let sw_dec_hw_enc = required_capability(&[
            "-vaapi_device",
            "/dev/dri/renderD128",
            "-c:v",
            "libdav1d",
            "-i",
            "/srv/media/av1.mkv",
            "-vf",
            "format=nv12,hwupload",
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ]);
        assert_eq!(sw_dec_hw_enc.decoder.as_deref(), Some("libdav1d"));
        assert_eq!(sw_dec_hw_enc.required_hw_decoder(), None);

        // Pure software transcode has decoder recorded, required_hw_decoder = None.
        let pure_sw = required_capability(&[
            "-c:v",
            "hevc",
            "-i",
            "/srv/media/a.mkv",
            "-c:v",
            "libx264",
            "out.m3u8",
        ]);
        assert_eq!(pure_sw.decoder.as_deref(), Some("hevc"));
        assert_eq!(pure_sw.required_hw_decoder(), None);
    }

    #[test]
    fn plan_backend_adaptation_covers_native_cross_gpu_prefer_qsv_and_cpu() {
        use af_hardware::RenderNode;
        use std::path::PathBuf;

        let amd_node = RenderNode {
            path: PathBuf::from("/dev/dri/renderD128"),
            vendor_id: Some("0x1002".to_string()),
        };
        let intel_node = RenderNode {
            path: PathBuf::from("/dev/dri/renderD129"),
            vendor_id: Some("0x8086".to_string()),
        };

        let amd_encoders = vec_s(&["h264_vaapi", "hevc_vaapi", "libx264", "libx265"]);
        let intel_encoders = vec_s(&[
            "h264_vaapi",
            "hevc_vaapi",
            "h264_qsv",
            "hevc_qsv",
            "libx264",
            "libx265",
        ]);
        let cpu_encoders = vec_s(&["libx264", "libx265"]);
        let hd630_decoders = vec_s(&["h264", "hevc", "vp9"]);

        // 1. QSV job on AMD-only worker
        let qsv_args = vec_s(&[
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128,driver=iHD",
            "-init_hw_device",
            "qsv=qs@va",
            "-filter_hw_device",
            "qs",
            "-hwaccel",
            "qsv",
            "-hwaccel_output_format",
            "qsv",
            "-c:v",
            "hevc_qsv",
            "-i",
            "/srv/media/hdr.mkv",
            "-vf",
            "vpp_qsv=w=1920:h=1080:format=nv12",
            "-c:v",
            "h264_qsv",
            "out.m3u8",
        ]);
        let qsv_cap = required_capability(&qsv_args);
        assert_eq!(
            plan_backend_adaptation(
                &qsv_args,
                &qsv_cap,
                BackendAdaptMode::Off,
                &amd_encoders,
                &hd630_decoders,
                std::slice::from_ref(&amd_node),
            ),
            None
        );
        assert_eq!(
            plan_backend_adaptation(
                &qsv_args,
                &qsv_cap,
                BackendAdaptMode::Gpu,
                &amd_encoders,
                &hd630_decoders,
                std::slice::from_ref(&amd_node),
            ),
            Some(AdaptedTargetBackend::Vaapi)
        );
        assert_eq!(
            plan_backend_adaptation(
                &qsv_args,
                &qsv_cap,
                BackendAdaptMode::Off,
                &intel_encoders,
                &hd630_decoders,
                std::slice::from_ref(&intel_node),
            ),
            Some(AdaptedTargetBackend::Native)
        );

        // 2. Clean VA-API job on Intel with PreferQsv upgrades to Qsv; tonemap_vaapi stays Native on Intel and fails on AMD.
        let vaapi_args = vec_s(&[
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
            "-i",
            "/srv/media/in.mkv",
            "-vf",
            "scale_vaapi=w=1920:h=1080:format=nv12",
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ]);
        let vaapi_cap = required_capability(&vaapi_args);
        assert_eq!(
            plan_backend_adaptation(
                &vaapi_args,
                &vaapi_cap,
                BackendAdaptMode::PreferQsv,
                &intel_encoders,
                &hd630_decoders,
                std::slice::from_ref(&intel_node),
            ),
            Some(AdaptedTargetBackend::Qsv)
        );
        assert_eq!(
            plan_backend_adaptation(
                &vaapi_args,
                &vaapi_cap,
                BackendAdaptMode::Gpu,
                &intel_encoders,
                &hd630_decoders,
                std::slice::from_ref(&intel_node),
            ),
            Some(AdaptedTargetBackend::Native)
        );

        let tonemap_vaapi_args = vec_s(&[
            "-vaapi_device",
            "/dev/dri/renderD128",
            "-hwaccel",
            "vaapi",
            "-i",
            "/srv/media/hdr.mkv",
            "-vf",
            "tonemap_vaapi=format=nv12",
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ]);
        let tonemap_vaapi_cap = required_capability(&tonemap_vaapi_args);
        assert_eq!(
            plan_backend_adaptation(
                &tonemap_vaapi_args,
                &tonemap_vaapi_cap,
                BackendAdaptMode::All,
                &amd_encoders,
                &hd630_decoders,
                std::slice::from_ref(&amd_node),
            ),
            None
        );
        assert_eq!(
            plan_backend_adaptation(
                &tonemap_vaapi_args,
                &tonemap_vaapi_cap,
                BackendAdaptMode::PreferQsv,
                &intel_encoders,
                &hd630_decoders,
                std::slice::from_ref(&intel_node),
            ),
            Some(AdaptedTargetBackend::Native)
        );

        // 3. AV1 HW decode unsupported on HD 630 -> None in Gpu, Cpu in All!
        let av1_vaapi_args = vec_s(&[
            "-vaapi_device",
            "/dev/dri/renderD128",
            "-hwaccel",
            "vaapi",
            "-c:v",
            "av1",
            "-i",
            "/srv/media/av1.mkv",
            "-vf",
            "scale_vaapi=w=1280:h=720:format=nv12",
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ]);
        let av1_cap = required_capability(&av1_vaapi_args);
        assert_eq!(
            plan_backend_adaptation(
                &av1_vaapi_args,
                &av1_cap,
                BackendAdaptMode::Gpu,
                &intel_encoders,
                &hd630_decoders,
                std::slice::from_ref(&intel_node),
            ),
            None
        );
        assert_eq!(
            plan_backend_adaptation(
                &av1_vaapi_args,
                &av1_cap,
                BackendAdaptMode::All,
                &intel_encoders,
                &hd630_decoders,
                std::slice::from_ref(&intel_node),
            ),
            Some(AdaptedTargetBackend::Cpu)
        );

        // 4. CPU-only worker adapts VA-API H.264 only when mode == All.
        assert_eq!(
            plan_backend_adaptation(
                &vaapi_args,
                &vaapi_cap,
                BackendAdaptMode::Gpu,
                &cpu_encoders,
                &[],
                &[],
            ),
            None
        );
        assert_eq!(
            plan_backend_adaptation(
                &vaapi_args,
                &vaapi_cap,
                BackendAdaptMode::All,
                &cpu_encoders,
                &[],
                &[],
            ),
            Some(AdaptedTargetBackend::Cpu)
        );
    }

    #[test]
    fn adapt_args_qsv_to_vaapi_rewrites_pipeline_and_preserves_non_device_paths() {
        let qsv_opencl_args = vec_s(&[
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128,driver=iHD",
            "-init_hw_device",
            "qsv=qs@va",
            "-init_hw_device",
            "opencl=ocl@va",
            "-filter_hw_device",
            "qs",
            "-hwaccel",
            "qsv",
            "-hwaccel_output_format",
            "qsv",
            "-c:v",
            "hevc_qsv",
            "-i",
            "/srv/media/qsv_renderD128/hdr.mkv",
            "-vf",
            "vpp_qsv=format=p010,hwmap=derive_device=opencl,tonemap_opencl=format=nv12:p=bt709,hwmap=derive_device=qsv:reverse=1,format=qsv",
            "-codec:v:0",
            "hevc_qsv",
            "-preset",
            "faster",
            "-look_ahead",
            "1",
            "-look_ahead_depth",
            "40",
            "-async_depth",
            "4",
            "-low_power",
            "1",
            "-extbrc",
            "1",
            "-mbbrc",
            "1",
            "-b_strategy",
            "1",
            "-adaptive_i",
            "1",
            "-adaptive_b",
            "1",
            "-global_quality",
            "21",
            "-metadata",
            "title=hevc_qsv_demo",
            "/var/cache/jellyfin/transcodes/qsv.m3u8",
        ]);

        let adapted = adapt_args_for_backend(
            &qsv_opencl_args,
            AdaptedTargetBackend::Vaapi,
            Some("/dev/dri/renderD129"),
        )
        .expect("adapt QSV+OpenCL to VA-API");

        assert_eq!(
            adapted,
            vec_s(&[
                "-init_hw_device",
                "vaapi=va:/dev/dri/renderD129",
                "-init_hw_device",
                "opencl=ocl@va",
                "-filter_hw_device",
                "va",
                "-hwaccel",
                "vaapi",
                "-hwaccel_output_format",
                "vaapi",
                "-c:v",
                "hevc",
                "-i",
                "/srv/media/qsv_renderD128/hdr.mkv",
                "-vf",
                "scale_vaapi=format=p010,hwmap=derive_device=opencl,tonemap_opencl=format=nv12:p=bt709,hwmap=derive_device=vaapi:reverse=1,format=vaapi",
                "-codec:v:0",
                "hevc_vaapi",
                "-qp",
                "21",
                "-metadata",
                "title=hevc_qsv_demo",
                "/var/cache/jellyfin/transcodes/qsv.m3u8",
            ])
        );

        // `-qsv_device` without `-init_hw_device vaapi=...` synthesizes `-init_hw_device vaapi=va:<node>`.
        let qsv_dev_only = vec_s(&[
            "-qsv_device",
            "/dev/dri/renderD128",
            "-filter_hw_device",
            "ocl",
            "-i",
            "/srv/media/a.mkv",
            "-vf",
            "vpp_qsv=w=1920:h=1080:format=nv12:framerate=24",
            "-c:v",
            "h264_qsv",
            "out.m3u8",
        ]);
        let adapted2 = adapt_args_for_backend(
            &qsv_dev_only,
            AdaptedTargetBackend::Vaapi,
            Some("/dev/dri/renderD129"),
        )
        .expect("adapt -qsv_device to VA-API");
        assert_eq!(
            adapted2,
            vec_s(&[
                "-init_hw_device",
                "vaapi=va:/dev/dri/renderD129",
                "-filter_hw_device",
                "ocl",
                "-i",
                "/srv/media/a.mkv",
                "-vf",
                "scale_vaapi=w=1920:h=1080:format=nv12,fps=24",
                "-c:v",
                "h264_vaapi",
                "out.m3u8",
            ])
        );

        // Unsupported vpp_qsv option (`tonemap=`) and unknown `*_qsv` filter bail with Err.
        let vpp_tonemap = vec_s(&[
            "-qsv_device",
            "/dev/dri/renderD128",
            "-i",
            "/srv/media/hdr.mkv",
            "-vf",
            "vpp_qsv=tonemap=1:format=nv12",
            "-c:v",
            "h264_qsv",
            "out.m3u8",
        ]);
        assert!(adapt_args_for_backend(&vpp_tonemap, AdaptedTargetBackend::Vaapi, None).is_err());

        let unknown_qsv = vec_s(&[
            "-qsv_device",
            "/dev/dri/renderD128",
            "-i",
            "/srv/media/a.mkv",
            "-vf",
            "sharpness_qsv=1",
            "-c:v",
            "h264_qsv",
            "out.m3u8",
        ]);
        assert!(adapt_args_for_backend(&unknown_qsv, AdaptedTargetBackend::Vaapi, None).is_err());
    }

    #[test]
    fn adapt_args_vaapi_to_qsv_rewrites_clean_pipeline_and_rejects_mixed_or_tonemap() {
        let vaapi_args = vec_s(&[
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128,driver=iHD",
            "-filter_hw_device",
            "va",
            "-hwaccel",
            "vaapi",
            "-hwaccel_output_format",
            "vaapi",
            "-c:v",
            "hevc",
            "-i",
            "/srv/media/movie.mkv",
            "-vf",
            "deinterlace_vaapi,scale_vaapi=w=1920:h=1080:format=nv12,format=vaapi",
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ]);
        let adapted = adapt_args_for_backend(
            &vaapi_args,
            AdaptedTargetBackend::Qsv,
            Some("/dev/dri/renderD129"),
        )
        .expect("adapt clean VA-API to QSV");
        assert_eq!(
            adapted,
            vec_s(&[
                "-init_hw_device",
                "vaapi=va:/dev/dri/renderD129,driver=iHD",
                "-init_hw_device",
                "qsv=qs@va",
                "-filter_hw_device",
                "qs",
                "-hwaccel",
                "qsv",
                "-hwaccel_output_format",
                "qsv",
                "-c:v",
                "hevc_qsv",
                "-i",
                "/srv/media/movie.mkv",
                "-vf",
                "deinterlace_qsv,scale_qsv=w=1920:h=1080:format=nv12,format=qsv",
                "-c:v",
                "h264_qsv",
                "out.m3u8",
            ])
        );

        // Reject tonemap_vaapi, opencl, and vulkan/libplacebo pipelines.
        for bad_graph in [
            "tonemap_vaapi=format=nv12",
            "hwmap=derive_device=opencl,tonemap_opencl=format=nv12",
            "hwmap=derive_device=vulkan,libplacebo=tonemapping=bt2390",
            "overlay_vaapi=x=0:y=0",
        ] {
            let args = vec_s(&[
                "-vaapi_device",
                "/dev/dri/renderD128",
                "-i",
                "/srv/media/a.mkv",
                "-vf",
                bad_graph,
                "-c:v",
                "h264_vaapi",
                "out.m3u8",
            ]);
            assert!(
                adapt_args_for_backend(&args, AdaptedTargetBackend::Qsv, None).is_err(),
                "expected Err adapting '{bad_graph}' to QSV"
            );
        }
    }

    #[test]
    fn adapt_args_hw_to_cpu_strips_gpu_flags_rewrites_filters_and_rejects_gpu_tonemap() {
        let vaapi_sub = vec_s(&[
            "-vaapi_device",
            "/dev/dri/renderD128",
            "-hwaccel",
            "vaapi",
            "-hwaccel_output_format",
            "vaapi",
            "-extra_hw_frames",
            "24",
            "-c:v",
            "hevc_qsv",
            "-i",
            "/srv/media/anime.mkv",
            "-filter_complex",
            "[0:v]scale_vaapi=w=1920:h=1080:format=p010,hwdownload,subtitles=filename='/var/cache/jellyfin/ep1.ass',hwupload[out]",
            "-map",
            "[out]",
            "-c:v",
            "h264_vaapi",
            "-rc_mode",
            "CQP",
            "-qp",
            "22",
            "out.m3u8",
        ]);
        let cpu = adapt_args_for_backend(&vaapi_sub, AdaptedTargetBackend::Cpu, None)
            .expect("adapt VA-API + subtitles to CPU");
        assert_eq!(
            cpu,
            vec_s(&[
                "-c:v",
                "hevc",
                "-i",
                "/srv/media/anime.mkv",
                "-filter_complex",
                "[0:v]scale=w=1920:h=1080,format=yuv420p,subtitles=filename='/var/cache/jellyfin/ep1.ass'[out]",
                "-map",
                "[out]",
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "out.m3u8",
            ])
        );

        // Stripping hwupload/format=vaapi ensures format=yuv420p is present.
        let bare_hw = vec_s(&[
            "-vaapi_device",
            "/dev/dri/renderD128",
            "-i",
            "/srv/media/a.mkv",
            "-vf",
            "hwupload,format=vaapi",
            "-c:v",
            "hevc_vaapi",
            "out.m3u8",
        ]);
        let bare_cpu = adapt_args_for_backend(&bare_hw, AdaptedTargetBackend::Cpu, None)
            .expect("adapt bare hwupload to CPU");
        assert_eq!(
            bare_cpu,
            vec_s(&[
                "-i",
                "/srv/media/a.mkv",
                "-vf",
                "format=yuv420p",
                "-c:v",
                "libx265",
                "-preset",
                "veryfast",
                "out.m3u8",
            ])
        );

        // GPU-only tonemap/overlay filters bail with Err.
        for gpu_only in [
            "tonemap_opencl=format=nv12",
            "tonemap_vaapi=format=nv12",
            "libplacebo=tonemapping=bt2390",
            "overlay_vaapi=x=0:y=0",
            "overlay_qsv=x=0:y=0",
            "overlay_cuda=x=0:y=0",
            "overlay_opencl=x=0:y=0",
        ] {
            let args = vec_s(&[
                "-vaapi_device",
                "/dev/dri/renderD128",
                "-i",
                "/srv/media/hdr.mkv",
                "-vf",
                gpu_only,
                "-c:v",
                "h264_vaapi",
                "out.m3u8",
            ]);
            assert!(
                adapt_args_for_backend(&args, AdaptedTargetBackend::Cpu, None).is_err(),
                "expected Err adapting '{gpu_only}' to CPU"
            );
        }
    }

    #[test]
    fn apply_ffmpeg_thread_cap_clamps_and_injects_without_corrupting_values() {
        // Injects input and output -threads when absent.
        let injected = apply_ffmpeg_thread_cap(
            &[
                "-i",
                "/srv/media/a.mkv",
                "-c:v",
                "libx264",
                "-metadata",
                "title=-i",
                "out.m3u8",
            ],
            4,
        );
        assert_eq!(
            injected,
            vec_s(&[
                "-threads",
                "4",
                "-i",
                "/srv/media/a.mkv",
                "-c:v",
                "libx264",
                "-threads",
                "4",
                "-metadata",
                "title=-i",
                "out.m3u8",
            ])
        );

        // Clamps 0 and >max, preserves smaller explicit positive values.
        let clamped = apply_ffmpeg_thread_cap(
            &[
                "-threads",
                "0",
                "-i",
                "/srv/media/a.mkv",
                "-filter_threads",
                "16",
                "-filter_complex_threads",
                "0",
                "-c:v",
                "libx264",
                "-threads",
                "2",
                "out.m3u8",
            ],
            4,
        );
        assert_eq!(
            clamped,
            vec_s(&[
                "-threads",
                "4",
                "-i",
                "/srv/media/a.mkv",
                "-filter_threads",
                "4",
                "-filter_complex_threads",
                "4",
                "-c:v",
                "libx264",
                "-threads",
                "2",
                "out.m3u8",
            ])
        );

        // No -c:v inserts output -threads before final output (or before `--`).
        let no_vcodec = apply_ffmpeg_thread_cap(
            &["-threads", "2", "-i", "/srv/media/a.mkv", "-f", "null", "-"],
            4,
        );
        assert_eq!(
            no_vcodec,
            vec_s(&[
                "-threads",
                "2",
                "-i",
                "/srv/media/a.mkv",
                "-f",
                "null",
                "-threads",
                "4",
                "-",
            ])
        );

        // max_threads=0 clamps safely to 1.
        let min_one = apply_ffmpeg_thread_cap(&["-threads", "8", "-i", "in.mkv", "out.mkv"], 0);
        assert_eq!(
            min_one,
            vec_s(&["-threads", "1", "-i", "in.mkv", "-threads", "1", "out.mkv"])
        );
    }

    #[test]
    fn optimize_vulkan_tonemap_patterns_and_safety_guards() {
        // Pattern A: libplacebo with w/h and tonemapping.
        let pat_a = "setparams=color_primaries=bt2020,hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:format=nv12:tonemapping=bt.2390:color_primaries=bt709,hwmap=derive_device=vaapi:reverse=1";
        assert_eq!(
            optimize_vulkan_tonemap_filtergraph(pat_a).as_deref(),
            Some(
                "setparams=color_primaries=bt2020,scale_vaapi=w=1920:h=1080:format=p010,hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:format=nv12:tonemapping=bt.2390:color_primaries=bt709,hwmap=derive_device=vaapi:reverse=1"
            )
        );

        // Pattern A with -2 aspect dimension and explicit force_original_aspect_ratio=disable.
        let pat_a_neg2 = "hwmap=derive_device=vulkan,libplacebo=w=1280:h=-2:force_original_aspect_ratio=disable:tonemapping=hable";
        assert_eq!(
            optimize_vulkan_tonemap_filtergraph(pat_a_neg2).as_deref(),
            Some(
                "scale_vaapi=w=1280:h=-2:format=p010,hwmap=derive_device=vulkan,libplacebo=w=1280:h=-2:force_original_aspect_ratio=disable:tonemapping=hable"
            )
        );

        // Pattern B with format= simplifies scale_vulkan to format only.
        let pat_b_fmt = "hwmap=derive_device=vulkan,libplacebo=tonemapping=bt.2390:colorspace=bt709,scale_vulkan=w=1920:h=1080:format=nv12,hwmap=derive_device=vaapi:reverse=1";
        assert_eq!(
            optimize_vulkan_tonemap_filtergraph(pat_b_fmt).as_deref(),
            Some(
                "scale_vaapi=w=1920:h=1080:format=p010,hwmap=derive_device=vulkan,libplacebo=tonemapping=bt.2390:colorspace=bt709,scale_vulkan=format=nv12,hwmap=derive_device=vaapi:reverse=1"
            )
        );

        // Pattern B with only w/h removes scale_vulkan completely.
        let pat_b_only_wh = "hwmap=derive_device=vulkan,libplacebo=tonemapping=bt.2390,scale_vulkan=w=1280:h=720,hwmap=derive_device=vaapi:reverse=1";
        assert_eq!(
            optimize_vulkan_tonemap_filtergraph(pat_b_only_wh).as_deref(),
            Some(
                "scale_vaapi=w=1280:h=720:format=p010,hwmap=derive_device=vulkan,libplacebo=tonemapping=bt.2390,hwmap=derive_device=vaapi:reverse=1"
            )
        );

        // Safety guards: all must return None.
        for unsafe_graph in [
            // Multi-branch `;`
            "[0:v]hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:tonemapping=hable[v];[v][1:s]overlay[out]",
            // scale_vaapi already precedes hwmap
            "scale_vaapi=w=1920:h=1080:format=p010,hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:tonemapping=hable",
            // Post-libplacebo subtitle/crop/pad/transpose/rotate/deinterlace
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:tonemapping=hable,hwdownload,subtitles=f=/tmp/a.ass",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:tonemapping=hable,crop=1280:720:0:0",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:tonemapping=hable,pad=1920:1080",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:tonemapping=hable,transpose=1",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:tonemapping=hable,rotate=PI/2",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:tonemapping=hable,deinterlace_vaapi",
            // Crop/aspect params inside libplacebo
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:crop_w=1920:tonemapping=hable",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:pad_crop_ratio=0.5:tonemapping=hable",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:force_original_aspect_ratio=decrease:tonemapping=hable",
            // Expression dims
            "hwmap=derive_device=vulkan,libplacebo=w=iw/2:h=ih/2:tonemapping=hable",
        ] {
            assert_eq!(
                optimize_vulkan_tonemap_filtergraph(unsafe_graph),
                None,
                "expected None for '{unsafe_graph}'"
            );
        }

        // optimize_vulkan_tonemap_args applies only when VA-API frames are proven to enter hwmap.
        let vaapi_vk_args = vec_s(&[
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128",
            "-init_hw_device",
            "vulkan=vk@va",
            "-filter_hw_device",
            "va",
            "-hwaccel",
            "vaapi",
            "-hwaccel_output_format",
            "vaapi",
            "-i",
            "/srv/media/hdr.mkv",
            "-vf",
            pat_a,
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ]);
        let opt_args = optimize_vulkan_tonemap_args(&vaapi_vk_args);
        let opt_vf_idx = opt_args
            .iter()
            .position(|a| a == "-vf")
            .expect("-vf present")
            + 1;
        assert!(opt_args[opt_vf_idx].starts_with(
            "setparams=color_primaries=bt2020,scale_vaapi=w=1920:h=1080:format=p010,hwmap=derive_device=vulkan"
        ));

        // Without VA-API setup (or on QSV+Vulkan frames), args remain unchanged.
        let vk_only_args = vec_s(&[
            "-init_hw_device",
            "vulkan=vk:0",
            "-i",
            "/srv/media/hdr.mkv",
            "-vf",
            pat_a,
            "-c:v",
            "libx264",
            "out.m3u8",
        ]);
        assert_eq!(optimize_vulkan_tonemap_args(&vk_only_args), vk_only_args);

        let qsv_vk_args = vec_s(&[
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128",
            "-init_hw_device",
            "qsv=qs@va",
            "-init_hw_device",
            "vulkan=vk@va",
            "-hwaccel",
            "qsv",
            "-i",
            "/srv/media/hdr.mkv",
            "-vf",
            pat_a,
            "-c:v",
            "h264_qsv",
            "out.m3u8",
        ]);
        assert_eq!(optimize_vulkan_tonemap_args(&qsv_vk_args), qsv_vk_args);
    }

    #[test]
    fn explicit_filter_option_translation_deinterlace_and_overlay() {
        // 1. deinterlace_qsv -> deinterlace_vaapi
        let qsv_deint_adv = vec_s(&[
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128,driver=iHD",
            "-init_hw_device",
            "qsv=qs@va",
            "-filter_hw_device",
            "qs",
            "-hwaccel",
            "qsv",
            "-hwaccel_output_format",
            "qsv",
            "-i",
            "/srv/media/interlaced.ts",
            "-vf",
            "deinterlace_qsv=mode=advanced:async_depth=4",
            "-c:v",
            "h264_qsv",
            "out.m3u8",
        ]);
        let va_adv = adapt_args_for_backend(
            &qsv_deint_adv,
            AdaptedTargetBackend::Vaapi,
            Some("/dev/dri/renderD128"),
        )
        .expect("deinterlace_qsv mode=advanced adapts cleanly");
        assert!(
            va_adv.contains(&"deinterlace_vaapi=mode=motion_adaptive".to_string()),
            "got: {va_adv:?}"
        );

        let qsv_deint_bob = vec_s(&[
            "-qsv_device",
            "/dev/dri/renderD128",
            "-i",
            "/srv/media/interlaced.ts",
            "-vf",
            "deinterlace_qsv=mode=1:async_depth=2",
            "-c:v",
            "h264_qsv",
            "out.m3u8",
        ]);
        let va_bob = adapt_args_for_backend(
            &qsv_deint_bob,
            AdaptedTargetBackend::Vaapi,
            Some("/dev/dri/renderD128"),
        )
        .expect("deinterlace_qsv mode=1 adapts to mode=bob");
        assert!(va_bob.contains(&"deinterlace_vaapi=mode=bob".to_string()));

        let qsv_deint_only_async = vec_s(&[
            "-qsv_device",
            "/dev/dri/renderD128",
            "-i",
            "/srv/media/interlaced.ts",
            "-vf",
            "deinterlace_qsv=async_depth=4",
            "-c:v",
            "h264_qsv",
            "out.m3u8",
        ]);
        let va_only_async = adapt_args_for_backend(
            &qsv_deint_only_async,
            AdaptedTargetBackend::Vaapi,
            Some("/dev/dri/renderD128"),
        )
        .expect("deinterlace_qsv async_depth-only strips option cleanly");
        assert!(va_only_async.contains(&"deinterlace_vaapi".to_string()));

        // Reject unknown deinterlace_qsv options / modes
        for bad in [
            "deinterlace_qsv=mode=weave",
            "deinterlace_qsv=rate=field",
            "deinterlace_qsv=unknown=1",
            "deinterlace_qsv=advanced",
        ] {
            let args = vec_s(&[
                "-qsv_device",
                "/dev/dri/renderD128",
                "-i",
                "/srv/media/a.ts",
                "-vf",
                bad,
                "-c:v",
                "h264_qsv",
                "out.m3u8",
            ]);
            assert!(
                adapt_args_for_backend(&args, AdaptedTargetBackend::Vaapi, None).is_err(),
                "expected Err for '{bad}'"
            );
        }

        // 2. deinterlace_vaapi -> deinterlace_qsv
        for (va_filter, expected_qsv_filter) in [
            ("deinterlace_vaapi=mode=bob", "deinterlace_qsv=mode=bob"),
            (
                "deinterlace_vaapi=mode=default:rate=frame:auto=0",
                "deinterlace_qsv=mode=advanced",
            ),
            (
                "deinterlace_vaapi=mode=motion_adaptive",
                "deinterlace_qsv=mode=advanced",
            ),
            (
                "deinterlace_vaapi=mode=motion_compensated:auto=0",
                "deinterlace_qsv=mode=advanced",
            ),
            ("deinterlace_vaapi=rate=frame:auto=0", "deinterlace_qsv"),
        ] {
            let args = vec_s(&[
                "-vaapi_device",
                "/dev/dri/renderD128",
                "-i",
                "/srv/media/a.ts",
                "-vf",
                va_filter,
                "-c:v",
                "h264_vaapi",
                "out.m3u8",
            ]);
            let adapted = adapt_args_for_backend(
                &args,
                AdaptedTargetBackend::Qsv,
                Some("/dev/dri/renderD128"),
            )
            .unwrap_or_else(|e| panic!("expected Ok for '{va_filter}': {e}"));
            assert!(
                adapted.contains(&expected_qsv_filter.to_string()),
                "for '{va_filter}' expected '{expected_qsv_filter}', got {adapted:?}"
            );
        }

        // Reject untranslatable deinterlace_vaapi options (must fail closed so PreferQsv stays Native)
        for bad in [
            "deinterlace_vaapi=rate=field:auto=1",
            "deinterlace_vaapi=rate=field",
            "deinterlace_vaapi=auto=1",
            "deinterlace_vaapi=mode=weave",
            "deinterlace_vaapi=unknown=1",
            "deinterlace_vaapi=bob",
        ] {
            let args = vec_s(&[
                "-vaapi_device",
                "/dev/dri/renderD128",
                "-i",
                "/srv/media/a.ts",
                "-vf",
                bad,
                "-c:v",
                "h264_vaapi",
                "out.m3u8",
            ]);
            assert!(
                adapt_args_for_backend(&args, AdaptedTargetBackend::Qsv, None).is_err(),
                "expected Err for '{bad}'"
            );
        }

        // Verify plan_backend_adaptation in PreferQsv falls back to Native on deinterlace_vaapi=rate=field:auto=1
        let intel_node = af_hardware::RenderNode {
            path: std::path::PathBuf::from("/dev/dri/renderD128"),
            vendor_id: Some("0x8086".to_string()),
        };
        let intel_encoders = vec_s(&["h264_vaapi", "h264_qsv", "libx264"]);
        let field_deint = vec_s(&[
            "-vaapi_device",
            "/dev/dri/renderD128",
            "-hwaccel",
            "vaapi",
            "-i",
            "/srv/media/a.ts",
            "-vf",
            "deinterlace_vaapi=rate=field:auto=1",
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ]);
        let field_cap = required_capability(&field_deint);
        assert_eq!(
            plan_backend_adaptation(
                &field_deint,
                &field_cap,
                BackendAdaptMode::PreferQsv,
                &intel_encoders,
                &[],
                std::slice::from_ref(&intel_node),
            ),
            Some(AdaptedTargetBackend::Native)
        );

        // 3. overlay_qsv -> overlay_vaapi
        let overlay_qsv = vec_s(&[
            "-qsv_device",
            "/dev/dri/renderD128",
            "-i",
            "/srv/media/v.mkv",
            "-i",
            "/srv/media/s.mkv",
            "-filter_complex",
            "[0:v][1:v]overlay_qsv=x=10:y=20:w=640:h=360:alpha=128:eof_action=repeat:shortest=1:repeatlast=0:ts_sync_mode=nearest[out]",
            "-map",
            "[out]",
            "-c:v",
            "h264_qsv",
            "out.m3u8",
        ]);
        let overlay_va = adapt_args_for_backend(
            &overlay_qsv,
            AdaptedTargetBackend::Vaapi,
            Some("/dev/dri/renderD128"),
        )
        .expect("overlay_qsv adapts cleanly");
        assert!(
            overlay_va.contains(&"[0:v][1:v]overlay_vaapi=x=10:y=20:w=640:h=360:alpha=0.501961:eof_action=repeat:shortest=1:repeatlast=0:ts_sync_mode=nearest[out]".to_string()),
            "got: {overlay_va:?}"
        );

        // Edge alpha values 0 and 255
        for (qsv_alpha, va_alpha) in [("0", "0"), ("255", "1"), ("51", "0.2")] {
            let args = vec_s(&[
                "-qsv_device",
                "/dev/dri/renderD128",
                "-i",
                "/srv/media/v.mkv",
                "-filter_complex",
                &format!("[0:v][1:v]overlay_qsv=alpha={qsv_alpha}[out]"),
                "-c:v",
                "h264_qsv",
                "out.m3u8",
            ]);
            let adapted = adapt_args_for_backend(
                &args,
                AdaptedTargetBackend::Vaapi,
                Some("/dev/dri/renderD128"),
            )
            .expect("valid alpha");
            assert!(
                adapted.contains(&format!("[0:v][1:v]overlay_vaapi=alpha={va_alpha}[out]")),
                "got: {adapted:?}"
            );
        }

        // Out-of-range / unparseable alpha and unknown overlay_qsv keys fail closed
        for bad in [
            "[0:v][1:v]overlay_qsv=alpha=256[out]",
            "[0:v][1:v]overlay_qsv=alpha=-1[out]",
            "[0:v][1:v]overlay_qsv=alpha=0.5[out]",
            "[0:v][1:v]overlay_qsv=alpha=abc[out]",
            "[0:v][1:v]overlay_qsv=eval=frame[out]",
            "[0:v][1:v]overlay_qsv=10:20[out]",
        ] {
            let args = vec_s(&[
                "-qsv_device",
                "/dev/dri/renderD128",
                "-i",
                "/srv/media/v.mkv",
                "-filter_complex",
                bad,
                "-c:v",
                "h264_qsv",
                "out.m3u8",
            ]);
            assert!(
                adapt_args_for_backend(&args, AdaptedTargetBackend::Vaapi, None).is_err(),
                "expected Err for '{bad}'"
            );
        }
    }

    #[test]
    fn optimize_vulkan_tonemap_rejects_non_vaapi_frames_and_geometry_options() {
        let base_vf = "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:tonemapping=bt.2390:format=nv12,hwmap=derive_device=vaapi:reverse=1";

        // 1. Software decode + VA-API encode (no -hwaccel vaapi, no hwupload) -> MUST NOT rewrite!
        let sw_dec_vaapi_enc = vec_s(&[
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128",
            "-init_hw_device",
            "vulkan=vk@va",
            "-filter_hw_device",
            "va",
            "-i",
            "/srv/media/hdr.mkv",
            "-vf",
            base_vf,
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ]);
        assert_eq!(
            optimize_vulkan_tonemap_args(&sw_dec_vaapi_enc),
            sw_dec_vaapi_enc
        );

        // 2. -hwaccel vaapi WITHOUT -hwaccel_output_format vaapi -> MUST NOT rewrite!
        let missing_out_fmt = vec_s(&[
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128",
            "-init_hw_device",
            "vulkan=vk@va",
            "-filter_hw_device",
            "va",
            "-hwaccel",
            "vaapi",
            "-i",
            "/srv/media/hdr.mkv",
            "-vf",
            base_vf,
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ]);
        assert_eq!(
            optimize_vulkan_tonemap_args(&missing_out_fmt),
            missing_out_fmt
        );

        // 3. hwdownload before hwmap=derive_device=vulkan without subsequent VA-API hwupload -> MUST NOT rewrite!
        let hwdownload_before = vec_s(&[
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128",
            "-init_hw_device",
            "vulkan=vk@va",
            "-filter_hw_device",
            "va",
            "-hwaccel",
            "vaapi",
            "-hwaccel_output_format",
            "vaapi",
            "-i",
            "/srv/media/hdr.mkv",
            "-vf",
            &format!("hwdownload,format=nv12,{base_vf}"),
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ]);
        assert_eq!(
            optimize_vulkan_tonemap_args(&hwdownload_before),
            hwdownload_before
        );

        // 4. Software decode + explicit VA-API hwupload before hwmap -> DOES optimize (inserts scale_vaapi after hwupload)!
        let sw_dec_with_vaapi_upload = vec_s(&[
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128",
            "-init_hw_device",
            "vulkan=vk@va",
            "-filter_hw_device",
            "va",
            "-i",
            "/srv/media/hdr.mkv",
            "-vf",
            &format!("format=p010,hwupload,{base_vf}"),
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ]);
        let opt_upload = optimize_vulkan_tonemap_args(&sw_dec_with_vaapi_upload);
        let vf_idx = opt_upload.iter().position(|a| a == "-vf").unwrap() + 1;
        assert_eq!(
            opt_upload[vf_idx],
            format!("format=p010,hwupload,scale_vaapi=w=1920:h=1080:format=p010,{base_vf}")
        );

        // 5. hwupload targeting Vulkan (derive_device=vulkan or -filter_hw_device vk) -> MUST NOT rewrite!
        let vk_hwupload = vec_s(&[
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128",
            "-init_hw_device",
            "vulkan=vk@va",
            "-filter_hw_device",
            "vk",
            "-i",
            "/srv/media/hdr.mkv",
            "-vf",
            &format!("format=p010,hwupload,{base_vf}"),
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ]);
        assert_eq!(optimize_vulkan_tonemap_args(&vk_hwupload), vk_hwupload);

        // 6. Pre-hwmap software pixel filters / another hwmap / derive_device=vulkan hwupload -> MUST return None
        for unsafe_pre in [
            format!("hwdownload,{base_vf}"),
            format!("format=nv12,{base_vf}"),
            format!("subtitles=f=/tmp/a.ass,{base_vf}"),
            format!("ass=/tmp/a.ass,{base_vf}"),
            format!("yadif,{base_vf}"),
            format!("bwdif,{base_vf}"),
            format!("hwmap=derive_device=opencl,{base_vf}"),
            format!("hwupload=derive_device=vulkan,{base_vf}"),
        ] {
            assert_eq!(
                optimize_vulkan_tonemap_filtergraph(&unsafe_pre),
                None,
                "expected None for pre-hwmap graph '{unsafe_pre}'"
            );
        }

        // 7. libplacebo geometry / SAR / fit_mode / force_divisible_by guards -> MUST return None
        for unsafe_placebo in [
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:fit_mode=contain:tonemapping=hable",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:fit_mode=cover:tonemapping=hable",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:normalize_sar=true:tonemapping=hable",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:normalize_sar=1:tonemapping=hable",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:reset_sar=yes:tonemapping=hable",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:reset_sar=on:tonemapping=hable",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:crop_x=10:tonemapping=hable",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:crop_y=10:tonemapping=hable",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:pos_x=0:tonemapping=hable",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:pos_y=0:tonemapping=hable",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:pos_w=1920:tonemapping=hable",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:pos_h=1080:tonemapping=hable",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:force_divisible_by=2:tonemapping=hable",
        ] {
            assert_eq!(
                optimize_vulkan_tonemap_filtergraph(unsafe_placebo),
                None,
                "expected None for libplacebo geometry graph '{unsafe_placebo}'"
            );
        }

        // Default safe values for those options are still allowed
        let safe_defaults = "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:fit_mode=fill:normalize_sar=0:reset_sar=false:force_original_aspect_ratio=0:force_divisible_by=1:tonemapping=bt.2390";
        assert!(optimize_vulkan_tonemap_filtergraph(safe_defaults).is_some());
    }

    #[test]
    fn adapt_qsv_to_vaapi_handles_unnamed_vaapi_init_and_other_init_hw_devices() {
        // 1. Unnamed `-init_hw_device vaapi:/dev/dri/renderD128,driver=iHD` paired with `-init_hw_device qsv=qs@va`
        //    and `-filter_hw_device qs` gets named `vaapi=va:<node>` matching `-filter_hw_device va`.
        let unnamed_vaapi = vec_s(&[
            "-init_hw_device",
            "vaapi:/dev/dri/renderD128,driver=iHD",
            "-init_hw_device",
            "qsv=qs@vaapi0",
            "-filter_hw_device",
            "qs",
            "-hwaccel",
            "qsv",
            "-hwaccel_output_format",
            "qsv",
            "-i",
            "/srv/media/in.mkv",
            "-vf",
            "vpp_qsv=w=1280:h=720:format=nv12",
            "-c:v",
            "h264_qsv",
            "out.m3u8",
        ]);
        let adapted = adapt_args_for_backend(
            &unnamed_vaapi,
            AdaptedTargetBackend::Vaapi,
            Some("/dev/dri/renderD129"),
        )
        .expect("unnamed vaapi init adapts cleanly");
        assert_eq!(
            adapted,
            vec_s(&[
                "-init_hw_device",
                "vaapi=va:/dev/dri/renderD129",
                "-filter_hw_device",
                "va",
                "-hwaccel",
                "vaapi",
                "-hwaccel_output_format",
                "vaapi",
                "-i",
                "/srv/media/in.mkv",
                "-vf",
                "scale_vaapi=w=1280:h=720:format=nv12",
                "-c:v",
                "h264_vaapi",
                "out.m3u8",
            ])
        );

        // 2. Non-VAAPI/non-QSV `-init_hw_device` entries rewrite `:device` render node AND split `,options`
        //    before replacing `@<qsv_name>` -> `@<vaapi_dev_name>`.
        let other_devices = vec_s(&[
            "-init_hw_device",
            "vaapi=va0:/dev/dri/renderD128,driver=iHD",
            "-init_hw_device",
            "qsv=qs@va0",
            "-init_hw_device",
            "vulkan=vk:/dev/dri/renderD128,linear_images=1",
            "-init_hw_device",
            "opencl=ocl@qs,vendor_id=0x8086",
            "-init_hw_device",
            "opencl=ocl_direct:0.0",
            "-filter_hw_device",
            "qs",
            "-hwaccel",
            "qsv",
            "-i",
            "/srv/media/in.mkv",
            "-c:v",
            "h264_qsv",
            "out.m3u8",
        ]);
        let adapted_other = adapt_args_for_backend(
            &other_devices,
            AdaptedTargetBackend::Vaapi,
            Some("/dev/dri/renderD129"),
        )
        .expect("other -init_hw_device specs rewrite cleanly");
        assert!(
            adapted_other.contains(&"vulkan=vk:/dev/dri/renderD129,linear_images=1".to_string()),
            "got: {adapted_other:?}"
        );
        assert!(
            adapted_other.contains(&"opencl=ocl@va0,vendor_id=0x8086".to_string()),
            "got: {adapted_other:?}"
        );
        assert!(
            adapted_other.contains(&"opencl=ocl_direct:0.0".to_string()),
            "non-render-node device must remain untouched: {adapted_other:?}"
        );
    }

    #[test]
    fn apply_ffmpeg_thread_cap_handles_audio_scoped_threads_and_filter_complex_threads() {
        // 1. Audio-only `-threads:a 2` MUST NOT suppress injecting output `-threads 4` for video encode,
        //    and `-threads:a 16` is still clamped to 4.
        let audio_scoped = apply_ffmpeg_thread_cap(
            &[
                "-i",
                "/srv/media/a.mkv",
                "-c:v",
                "libx264",
                "-c:a",
                "aac",
                "-threads:a",
                "2",
                "out.m3u8",
            ],
            4,
        );
        assert_eq!(
            audio_scoped,
            vec_s(&[
                "-threads",
                "4",
                "-i",
                "/srv/media/a.mkv",
                "-c:v",
                "libx264",
                "-threads",
                "4",
                "-c:a",
                "aac",
                "-threads:a",
                "2",
                "out.m3u8",
            ])
        );

        let audio_oversized = apply_ffmpeg_thread_cap(
            &[
                "-threads:a",
                "16",
                "-i",
                "/srv/media/a.mkv",
                "-c:v",
                "libx264",
                "-threads:a:0",
                "0",
                "out.m3u8",
            ],
            4,
        );
        assert_eq!(
            audio_oversized,
            vec_s(&[
                "-threads:a",
                "4",
                "-threads",
                "4",
                "-i",
                "/srv/media/a.mkv",
                "-c:v",
                "libx264",
                "-threads",
                "4",
                "-threads:a:0",
                "4",
                "out.m3u8",
            ])
        );

        // Video-scoped `-threads:v 2` DOES satisfy video output threads (no duplicate `-threads 4`).
        let video_scoped = apply_ffmpeg_thread_cap(
            &[
                "-threads:v:0",
                "2",
                "-i",
                "/srv/media/a.mkv",
                "-c:v",
                "libx264",
                "-threads:v",
                "2",
                "out.m3u8",
            ],
            4,
        );
        assert_eq!(
            video_scoped,
            vec_s(&[
                "-threads:v:0",
                "2",
                "-i",
                "/srv/media/a.mkv",
                "-c:v",
                "libx264",
                "-threads:v",
                "2",
                "out.m3u8",
            ])
        );

        // 2. `-filter_complex` and `-lavfi` without `-filter_complex_threads` inject `-filter_complex_threads <cap>`.
        let fc = apply_ffmpeg_thread_cap(
            &[
                "-i",
                "/srv/media/a.mkv",
                "-filter_complex",
                "[0:v]scale=1280:720[v]",
                "-map",
                "[v]",
                "-c:v",
                "libx264",
                "out.m3u8",
            ],
            4,
        );
        assert_eq!(
            fc,
            vec_s(&[
                "-threads",
                "4",
                "-i",
                "/srv/media/a.mkv",
                "-filter_complex_threads",
                "4",
                "-filter_complex",
                "[0:v]scale=1280:720[v]",
                "-map",
                "[v]",
                "-c:v",
                "libx264",
                "-threads",
                "4",
                "out.m3u8",
            ])
        );

        let lavfi = apply_ffmpeg_thread_cap(
            &[
                "-i",
                "/srv/media/a.mkv",
                "-lavfi",
                "[0:v]scale=1280:720[v]",
                "-map",
                "[v]",
                "-c:v",
                "libx264",
                "out.m3u8",
            ],
            4,
        );
        assert_eq!(
            lavfi,
            vec_s(&[
                "-threads",
                "4",
                "-i",
                "/srv/media/a.mkv",
                "-filter_complex_threads",
                "4",
                "-lavfi",
                "[0:v]scale=1280:720[v]",
                "-map",
                "[v]",
                "-c:v",
                "libx264",
                "-threads",
                "4",
                "out.m3u8",
            ])
        );

        // Explicit `-filter_complex_threads 2` is preserved without injecting a second flag.
        let fc_explicit = apply_ffmpeg_thread_cap(
            &[
                "-i",
                "/srv/media/a.mkv",
                "-filter_complex_threads",
                "2",
                "-filter_complex",
                "[0:v]scale=1280:720[v]",
                "-map",
                "[v]",
                "-c:v",
                "libx264",
                "out.m3u8",
            ],
            4,
        );
        assert_eq!(
            fc_explicit
                .iter()
                .filter(|a| *a == "-filter_complex_threads")
                .count(),
            1
        );
        assert_eq!(
            fc_explicit,
            vec_s(&[
                "-threads",
                "4",
                "-i",
                "/srv/media/a.mkv",
                "-filter_complex_threads",
                "2",
                "-filter_complex",
                "[0:v]scale=1280:720[v]",
                "-map",
                "[v]",
                "-c:v",
                "libx264",
                "-threads",
                "4",
                "out.m3u8",
            ])
        );
    }

    #[test]
    fn required_capability_separates_vulkan_compute_from_vulkan_video() {
        // 1. VA-API decode + Vulkan libplacebo HDR tone-mapping -> Vulkan Compute ONLY, NOT Vulkan Video.
        let vaapi_placebo = [
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128",
            "-init_hw_device",
            "vulkan=vk@va",
            "-filter_hw_device",
            "va",
            "-hwaccel",
            "vaapi",
            "-hwaccel_output_format",
            "vaapi",
            "-c:v",
            "hevc",
            "-i",
            "/srv/media/hdr.mkv",
            "-vf",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:tonemapping=bt.2390:format=nv12,hwmap=derive_device=vaapi:reverse=1",
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ];
        let cap = required_capability(&vaapi_placebo);
        assert!(cap.requires_vulkan_compute);
        assert!(!cap.requires_vulkan_video);
        assert!(!cap.requires_vulkan_video_decode);
        assert_eq!(cap.required_hw_decoder(), Some("hevc"));

        // 2. CPU decode + Vulkan libplacebo -> Vulkan Compute ONLY, and required_hw_decoder() MUST be None!
        let cpu_placebo = [
            "-init_hw_device",
            "vulkan=vk",
            "-c:v",
            "av1",
            "-i",
            "/srv/media/hdr_av1.mkv",
            "-vf",
            "format=p010,hwupload,libplacebo=tonemapping=bt.2390:format=nv12,hwdownload,format=nv12",
            "-c:v",
            "libx264",
            "out.m3u8",
        ];
        let cap_cpu = required_capability(&cpu_placebo);
        assert!(cap_cpu.requires_vulkan_compute);
        assert!(!cap_cpu.requires_vulkan_video);
        assert!(!cap_cpu.requires_vulkan_video_decode);
        assert_eq!(cap_cpu.decoder.as_deref(), Some("av1"));
        assert_eq!(cap_cpu.required_hw_decoder(), None);

        // 3. `-init_hw_device vulkan=vk` + `format=vulkan,hwupload` -> Vulkan Compute ONLY.
        let vk_upload = [
            "-init_hw_device",
            "vulkan=vk",
            "-i",
            "/srv/media/clip.mkv",
            "-vf",
            "format=vulkan,hwupload,hwdownload,format=nv12",
            "-c:v",
            "libx264",
            "out.m3u8",
        ];
        let cap_up = required_capability(&vk_upload);
        assert!(cap_up.requires_vulkan_compute);
        assert!(!cap_up.requires_vulkan_video);
        assert!(!cap_up.requires_vulkan_video_decode);

        // 4. `-hwaccel vulkan` decode -> Vulkan Video + Vulkan Video Decode, NOT Vulkan Compute.
        let vk_decode = [
            "-init_hw_device",
            "vulkan=vk",
            "-hwaccel:v:0",
            "vulkan",
            "-hwaccel_output_format:v:0",
            "vulkan",
            "-c:v",
            "hevc",
            "-i",
            "/srv/media/clip.mkv",
            "-vf",
            "hwdownload,format=nv12",
            "-c:v",
            "libx264",
            "out.m3u8",
        ];
        let cap_dec = required_capability(&vk_decode);
        assert!(!cap_dec.requires_vulkan_compute);
        assert!(cap_dec.requires_vulkan_video);
        assert!(cap_dec.requires_vulkan_video_decode);
        assert_eq!(cap_dec.required_hw_decoder(), Some("hevc"));

        // 5. Explicit `av1_vulkan` input decoder -> Vulkan Video Decode with normalized "av1".
        let vk_explicit_dec = [
            "-c:v",
            "av1_vulkan",
            "-i",
            "/srv/media/clip.mkv",
            "-c:v",
            "libx264",
            "out.m3u8",
        ];
        let cap_exp_dec = required_capability(&vk_explicit_dec);
        assert!(!cap_exp_dec.requires_vulkan_compute);
        assert!(cap_exp_dec.requires_vulkan_video);
        assert!(cap_exp_dec.requires_vulkan_video_decode);
        assert_eq!(cap_exp_dec.required_hw_decoder(), Some("av1"));

        // 6. Output `h264_vulkan` with CPU decode -> Vulkan Video encode, NOT decode, NOT compute.
        let vk_encode = [
            "-c:v",
            "hevc",
            "-i",
            "/srv/media/clip.mkv",
            "-c:v",
            "h264_vulkan",
            "out.m3u8",
        ];
        let cap_enc = required_capability(&vk_encode);
        assert!(!cap_enc.requires_vulkan_compute);
        assert!(cap_enc.requires_vulkan_video);
        assert!(!cap_enc.requires_vulkan_video_decode);
        assert_eq!(cap_enc.required_hw_decoder(), None);

        // 7. Hybrid Vulkan Video decode + `scale_vulkan` compute filter -> BOTH compute & video.
        let vk_hybrid = [
            "-init_hw_device",
            "vulkan=vk",
            "-hwaccel",
            "vulkan",
            "-hwaccel_output_format",
            "vulkan",
            "-c:v",
            "h264_vulkan",
            "-i",
            "/srv/media/clip.mkv",
            "-vf",
            "scale_vulkan=w=1280:h=720:format=nv12",
            "-c:v",
            "h264_vulkan",
            "out.m3u8",
        ];
        let cap_hybrid = required_capability(&vk_hybrid);
        assert!(cap_hybrid.requires_vulkan_compute);
        assert!(cap_hybrid.requires_vulkan_video);
        assert!(cap_hybrid.requires_vulkan_video_decode);
        assert_eq!(cap_hybrid.required_hw_decoder(), Some("h264"));
    }

    #[test]
    fn plan_backend_adaptation_with_vulkan_enforces_compute_and_video_separation() {
        let amd_nodes = vec![af_hardware::RenderNode {
            path: std::path::PathBuf::from("/dev/dri/renderD128"),
            vendor_id: Some(PCI_VENDOR_AMD.to_string()),
        }];
        let encoders = vec_s(&[
            "h264_vaapi",
            "h264_vulkan",
            "hevc_vulkan",
            "ffv1_vulkan",
            "libx264",
        ]);
        let vaapi_decoders = vec_s(&["h264", "hevc"]);

        // 1. VA-API + Vulkan libplacebo succeeds when vulkan_compute=Some(true), vulkan_video=Some(false).
        let vaapi_placebo = [
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128",
            "-init_hw_device",
            "vulkan=vk@va",
            "-hwaccel",
            "vaapi",
            "-hwaccel_output_format",
            "vaapi",
            "-c:v",
            "hevc",
            "-i",
            "/srv/media/hdr.mkv",
            "-vf",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:tonemapping=bt.2390:format=nv12,hwmap=derive_device=vaapi:reverse=1",
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ];
        let cap_placebo = required_capability(&vaapi_placebo);
        let compute_only = WorkerVulkanCapabilities {
            vulkan_compute: Some(true),
            vulkan_video: Some(false),
            vulkan_video_decode_codecs: &[],
            vulkan_video_encode_codecs: &[],
        };
        assert_eq!(
            plan_backend_adaptation_with_vulkan(
                &vaapi_placebo,
                &cap_placebo,
                BackendAdaptMode::Gpu,
                &encoders,
                &vaapi_decoders,
                &amd_nodes,
                &compute_only,
            ),
            Some(AdaptedTargetBackend::Native)
        );

        // When vulkan_compute=Some(false), VA-API + libplacebo is rejected even in All mode.
        let compute_disabled = WorkerVulkanCapabilities {
            vulkan_compute: Some(false),
            vulkan_video: Some(false),
            vulkan_video_decode_codecs: &[],
            vulkan_video_encode_codecs: &[],
        };
        assert_eq!(
            plan_backend_adaptation_with_vulkan(
                &vaapi_placebo,
                &cap_placebo,
                BackendAdaptMode::All,
                &encoders,
                &vaapi_decoders,
                &amd_nodes,
                &compute_disabled,
            ),
            None
        );

        // 2. QSV + Vulkan libplacebo -> VA-API adaptation respects native_vulkan_compute_ok.
        let qsv_placebo = [
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128,driver=iHD",
            "-init_hw_device",
            "qsv=qs@va",
            "-init_hw_device",
            "vulkan=vk@va",
            "-filter_hw_device",
            "qs",
            "-hwaccel",
            "qsv",
            "-hwaccel_output_format",
            "qsv",
            "-c:v",
            "hevc_qsv",
            "-i",
            "/srv/media/hdr.mkv",
            "-vf",
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:tonemapping=bt.2390:format=nv12,hwmap=derive_device=qsv:reverse=1",
            "-c:v",
            "h264_qsv",
            "out.m3u8",
        ];
        let cap_qsv_placebo = required_capability(&qsv_placebo);
        assert_eq!(
            plan_backend_adaptation_with_vulkan(
                &qsv_placebo,
                &cap_qsv_placebo,
                BackendAdaptMode::Gpu,
                &encoders,
                &vaapi_decoders,
                &amd_nodes,
                &compute_only,
            ),
            Some(AdaptedTargetBackend::Vaapi)
        );
        assert_eq!(
            plan_backend_adaptation_with_vulkan(
                &qsv_placebo,
                &cap_qsv_placebo,
                BackendAdaptMode::Gpu,
                &encoders,
                &vaapi_decoders,
                &amd_nodes,
                &compute_disabled,
            ),
            None
        );

        // QSV + Vulkan Video cannot adapt to VA-API.
        let qsv_vk_video = [
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128",
            "-init_hw_device",
            "qsv=qs@va",
            "-hwaccel",
            "qsv",
            "-i",
            "/srv/media/in.mkv",
            "-c:v",
            "h264_vulkan",
            "out.m3u8",
        ];
        let cap_qsv_vk_vid = required_capability(&qsv_vk_video);
        assert_eq!(
            plan_backend_adaptation_with_vulkan(
                &qsv_vk_video,
                &cap_qsv_vk_vid,
                BackendAdaptMode::Gpu,
                &encoders,
                &vaapi_decoders,
                &amd_nodes,
                &compute_only,
            ),
            None
        );

        // 3. Pure Vulkan Video decode + encode checks decode & encode codecs independently of VA-API decoders.
        let vk_av1_to_h264 = [
            "-init_hw_device",
            "vulkan=vk",
            "-hwaccel",
            "vulkan",
            "-hwaccel_output_format",
            "vulkan",
            "-c:v",
            "av1",
            "-i",
            "/srv/media/av1.mkv",
            "-c:v",
            "h264_vulkan",
            "out.m3u8",
        ];
        let cap_vk_av1 = required_capability(&vk_av1_to_h264);

        // Disabled -> rejected in Gpu, adapted to Cpu in All.
        assert_eq!(
            plan_backend_adaptation_with_vulkan(
                &vk_av1_to_h264,
                &cap_vk_av1,
                BackendAdaptMode::Gpu,
                &encoders,
                &vaapi_decoders,
                &amd_nodes,
                &compute_only,
            ),
            None
        );
        assert_eq!(
            plan_backend_adaptation_with_vulkan(
                &vk_av1_to_h264,
                &cap_vk_av1,
                BackendAdaptMode::All,
                &encoders,
                &vaapi_decoders,
                &amd_nodes,
                &compute_only,
            ),
            Some(AdaptedTargetBackend::Cpu)
        );

        // Enabled with Vulkan Video AV1 decode + H264 encode (even though VA-API lacks AV1!) -> Native!
        let vk_dec_codecs = vec_s(&["av1", "h264"]);
        let vk_enc_codecs = vec_s(&["h264"]);
        let vk_video_caps = WorkerVulkanCapabilities {
            vulkan_compute: Some(true),
            vulkan_video: Some(true),
            vulkan_video_decode_codecs: &vk_dec_codecs,
            vulkan_video_encode_codecs: &vk_enc_codecs,
        };
        assert_eq!(
            plan_backend_adaptation_with_vulkan(
                &vk_av1_to_h264,
                &cap_vk_av1,
                BackendAdaptMode::Gpu,
                &encoders,
                &vaapi_decoders,
                &amd_nodes,
                &vk_video_caps,
            ),
            Some(AdaptedTargetBackend::Native)
        );

        // Enabled with empty decode codecs -> rejected for Vulkan Video decode even without explicit -c:v input.
        let vk_dec_no_codec_flag = [
            "-init_hw_device",
            "vulkan=vk",
            "-hwaccel",
            "vulkan",
            "-i",
            "/srv/media/in.mkv",
            "-c:v",
            "h264_vulkan",
            "out.m3u8",
        ];
        let cap_vk_dec_only_enc = required_capability(&vk_dec_no_codec_flag);
        let encode_only_vk = WorkerVulkanCapabilities {
            vulkan_compute: Some(true),
            vulkan_video: Some(true),
            vulkan_video_decode_codecs: &[],
            vulkan_video_encode_codecs: &vk_enc_codecs,
        };
        assert_eq!(
            plan_backend_adaptation_with_vulkan(
                &vk_dec_no_codec_flag,
                &cap_vk_dec_only_enc,
                BackendAdaptMode::Gpu,
                &encoders,
                &vaapi_decoders,
                &amd_nodes,
                &encode_only_vk,
            ),
            None
        );

        // Enabled with h264 encode only -> rejects hevc_vulkan and ffv1_vulkan.
        for bad_enc in ["hevc_vulkan", "ffv1_vulkan"] {
            let enc_job = ["-i", "/srv/media/in.mkv", "-c:v", bad_enc, "out.m3u8"];
            let cap_bad = required_capability(&enc_job);
            assert_eq!(
                plan_backend_adaptation_with_vulkan(
                    &enc_job,
                    &cap_bad,
                    BackendAdaptMode::Gpu,
                    &encoders,
                    &vaapi_decoders,
                    &amd_nodes,
                    &vk_video_caps,
                ),
                None,
                "unsupported Vulkan Video encoder '{bad_enc}' must be rejected"
            );
        }

        // 4. CPU decode + Vulkan libplacebo succeeds even when VA-API decoders lack AV1 and vulkan_video=Some(false).
        let cpu_av1_placebo = [
            "-init_hw_device",
            "vulkan=vk",
            "-c:v",
            "av1",
            "-i",
            "/srv/media/av1_hdr.mkv",
            "-vf",
            "format=p010,hwupload,libplacebo=tonemapping=bt.2390:format=nv12,hwdownload,format=nv12",
            "-c:v",
            "libx264",
            "out.m3u8",
        ];
        let cap_cpu_av1 = required_capability(&cpu_av1_placebo);
        assert_eq!(
            plan_backend_adaptation_with_vulkan(
                &cpu_av1_placebo,
                &cap_cpu_av1,
                BackendAdaptMode::Gpu,
                &encoders,
                &vaapi_decoders,
                &amd_nodes,
                &compute_only,
            ),
            Some(AdaptedTargetBackend::Native)
        );

        // 5. Unrecognized `*_vulkan` / unsupported input decoders under Vulkan Video decode
        //    must fail closed even when `vulkan_video = Some(true)` with `["h264", "hevc", "av1"]`.
        let all_vk_dec = vec_s(&["h264", "hevc", "av1"]);
        let all_vk_video_caps = WorkerVulkanCapabilities {
            vulkan_compute: Some(true),
            vulkan_video: Some(true),
            vulkan_video_decode_codecs: &all_vk_dec,
            vulkan_video_encode_codecs: &vk_enc_codecs,
        };
        for bad_dec in ["ffv1_vulkan", "prores_vulkan", "mpeg4"] {
            let dec_job = [
                "-init_hw_device",
                "vulkan=vk",
                "-hwaccel",
                "vulkan",
                "-c:v",
                bad_dec,
                "-i",
                "/srv/media/in.mkv",
                "-c:v",
                "h264_vulkan",
                "out.m3u8",
            ];
            let cap_bad_dec = required_capability(&dec_job);
            assert!(cap_bad_dec.requires_vulkan_video_decode);
            assert_eq!(cap_bad_dec.decoder.as_deref(), Some(bad_dec));
            assert_eq!(cap_bad_dec.required_hw_decoder(), None);
            assert_eq!(
                plan_backend_adaptation_with_vulkan(
                    &dec_job,
                    &cap_bad_dec,
                    BackendAdaptMode::Gpu,
                    &encoders,
                    &vaapi_decoders,
                    &amd_nodes,
                    &all_vk_video_caps,
                ),
                None,
                "unsupported Vulkan Video input decoder '{bad_dec}' must fail closed"
            );
        }
        // Implicit `-hwaccel vulkan` without explicit `-c:v` input decoder still succeeds when
        // Vulkan Video decode codecs are present.
        assert_eq!(
            plan_backend_adaptation_with_vulkan(
                &vk_dec_no_codec_flag,
                &cap_vk_dec_only_enc,
                BackendAdaptMode::Gpu,
                &encoders,
                &vaapi_decoders,
                &amd_nodes,
                &all_vk_video_caps,
            ),
            Some(AdaptedTargetBackend::Native)
        );

        // 6. Hybrid Vulkan Video decode + VA-API encode checks Vulkan Video decode codecs, NOT VA-API `hw_decoders`.
        let hybrid_vk_dec_vaapi_enc = [
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128",
            "-init_hw_device",
            "vulkan=vk@va",
            "-hwaccel",
            "vulkan",
            "-c:v",
            "av1",
            "-i",
            "in.mkv",
            "-vf",
            "hwmap=derive_device=vaapi:reverse=1",
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ];
        let cap_hybrid = required_capability(&hybrid_vk_dec_vaapi_enc);
        assert!(cap_hybrid.requires_vulkan_video);
        assert!(cap_hybrid.requires_vulkan_video_decode);
        assert!(!cap_hybrid.requires_non_vulkan_hw_decode);
        assert_eq!(cap_hybrid.required_hw_decoder(), Some("av1"));

        let vaapi_only_encoders = vec_s(&["h264_vaapi"]);
        let av1_vk_dec = vec_s(&["av1"]);
        let hybrid_vk_caps = WorkerVulkanCapabilities {
            vulkan_compute: Some(true),
            vulkan_video: Some(true),
            vulkan_video_decode_codecs: &av1_vk_dec,
            vulkan_video_encode_codecs: &[],
        };
        assert_eq!(
            plan_backend_adaptation_with_vulkan(
                &hybrid_vk_dec_vaapi_enc,
                &cap_hybrid,
                BackendAdaptMode::Gpu,
                &vaapi_only_encoders,
                &vaapi_decoders, // ["h264", "hevc"] (no VA-API AV1)
                &amd_nodes,
                &hybrid_vk_caps,
            ),
            Some(AdaptedTargetBackend::Native)
        );

        // When Vulkan Video decode lacks AV1, the hybrid pipeline must be rejected even if VA-API has other codecs.
        let h264_only_vk_dec = vec_s(&["h264", "hevc"]);
        let no_av1_vk_caps = WorkerVulkanCapabilities {
            vulkan_compute: Some(true),
            vulkan_video: Some(true),
            vulkan_video_decode_codecs: &h264_only_vk_dec,
            vulkan_video_encode_codecs: &[],
        };
        assert_eq!(
            plan_backend_adaptation_with_vulkan(
                &hybrid_vk_dec_vaapi_enc,
                &cap_hybrid,
                BackendAdaptMode::Gpu,
                &vaapi_only_encoders,
                &vaapi_decoders,
                &amd_nodes,
                &no_av1_vk_caps,
            ),
            None
        );

        // Explicit `-hwaccel vaapi` alongside `-hwaccel vulkan` sets `requires_non_vulkan_hw_decode`
        // so VA-API `hw_decoders` is still enforced.
        let dual_hwaccel = [
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128",
            "-hwaccel",
            "vaapi",
            "-hwaccel",
            "vulkan",
            "-c:v",
            "av1",
            "-i",
            "in.mkv",
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ];
        let cap_dual = required_capability(&dual_hwaccel);
        assert!(cap_dual.requires_vulkan_video_decode);
        assert!(cap_dual.requires_non_vulkan_hw_decode);
        assert_eq!(
            plan_backend_adaptation_with_vulkan(
                &dual_hwaccel,
                &cap_dual,
                BackendAdaptMode::Gpu,
                &vaapi_only_encoders,
                &vaapi_decoders,
                &amd_nodes,
                &hybrid_vk_caps,
            ),
            None
        );
    }

    #[test]
    fn silo_synthetic_probes_and_caps_checks_detected_as_probes() {
        // 1. Silo gpudetect / encoder_warmup / vaapi_rate_control lavfi -> -f null -
        let qsv_warmup = [
            "-hide_banner",
            "-loglevel",
            "error",
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128,driver=iHD,kernel_driver=i915,vendor_id=0x8086",
            "-init_hw_device",
            "qsv=qs@va",
            "-filter_hw_device",
            "va",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=64x64:rate=1",
            "-vf",
            "format=nv12,hwupload,hwmap=derive_device=qsv,format=qsv",
            "-frames:v",
            "1",
            "-c:v",
            "h264_qsv",
            "-f",
            "null",
            "-",
        ];
        assert!(is_probe(&qsv_warmup));

        // 2. Silo overlay_cuda smoke probe (two lavfi color sources -> -f null -)
        let overlay_cuda_smoke = [
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "error",
            "-init_hw_device",
            "cuda=cu:0",
            "-filter_hw_device",
            "cu",
            "-f",
            "lavfi",
            "-i",
            "color=s=64x64:d=0.04",
            "-f",
            "lavfi",
            "-i",
            "color=c=red@0.5:s=32x32:d=0.04",
            "-filter_complex",
            "[0:v]format=nv12,hwupload[m];[1:v]format=yuva420p,hwupload[s];[m][s]overlay_cuda[out]",
            "-map",
            "[out]",
            "-frames:v",
            "1",
            "-f",
            "null",
            "-",
        ];
        assert!(is_probe(&overlay_cuda_smoke));

        // 3. Silo transformations_v3 surround MP4 smoke (lavfi anullsrc -> pipe:1)
        let surround_smoke = [
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=48000:cl=5.1",
            "-frames:a",
            "1",
            "-c:a",
            "eac3",
            "-b:a",
            "384k",
            "-f",
            "mp4",
            "-movflags",
            "+frag_keyframe+empty_moov+delay_moov+default_base_moof",
            "pipe:1",
        ];
        assert!(is_probe(&surround_smoke));

        // 4. Silo tonemap/probe_smoke.go (hevc fixture -> -f null -)
        let tonemap_smoke = [
            "-hide_banner",
            "-loglevel",
            "error",
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128",
            "-init_hw_device",
            "opencl=ocl@va",
            "-filter_hw_device",
            "va",
            "-hwaccel",
            "vaapi",
            "-hwaccel_output_format",
            "vaapi",
            "-f",
            "hevc",
            "-i",
            "/var/cache/silo/af-tmp/silo-tonemap-probe-987654.hevc",
            "-vf",
            "hwmap=derive_device=opencl,tonemap_opencl=format=nv12,hwmap=derive_device=vaapi:reverse=1",
            "-frames:v",
            "1",
            "-c:v",
            "h264_vaapi",
            "-f",
            "null",
            "-",
        ];
        assert!(is_probe(&tonemap_smoke));

        // 5. Silo mediasample/caps.go checkConcatSamples (-f concat ... -i pipe:0 -f null -)
        let concat_caps = [
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-f",
            "concat",
            "-safe",
            "0",
            "-auto_convert",
            "0",
            "-i",
            "pipe:0",
            "-f",
            "null",
            "-",
        ];
        assert!(is_probe(&concat_caps));

        // 6. Silo mediasample/probe.go zero-duration header probe (-t 0 -f null -)
        let header_probe = [
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
            "/srv/media/movie.mkv",
            "-map",
            "0:V:0",
            "-c",
            "copy",
            "-t",
            "0",
            "-f",
            "null",
            "-",
        ];
        assert!(is_probe(&header_probe));

        // 7. Non-probes: real Silo HLS VOD transcode and real concat blackframe analysis.
        let real_silo_hls = [
            "-hide_banner",
            "-loglevel",
            "error",
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128",
            "-filter_hw_device",
            "va",
            "-hwaccel",
            "vaapi",
            "-hwaccel_output_format",
            "vaapi",
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "h264_vaapi",
            "-qp",
            "23",
            "-f",
            "hls",
            "-hls_segment_type",
            "fmp4",
            "-hls_segment_options",
            "movflags=+frag_discont",
            "-hls_segment_filename",
            "/var/cache/silo/transcode/sess1/seg_%05d.m4s",
            "/var/cache/silo/transcode/sess1/stream.m3u8",
        ];
        assert!(!is_probe(&real_silo_hls));

        let real_blackframe = [
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "info",
            "-protocol_whitelist",
            "file,pipe",
            "-f",
            "concat",
            "-safe",
            "0",
            "-i",
            "pipe:0",
            "-vf",
            "blackframe,signalstats,metadata=print",
            "-f",
            "null",
            "-",
        ];
        assert!(!is_probe(&real_blackframe));
    }

    #[test]
    fn silo_qsv_to_vaapi_strips_intel_spec_forced_idr_and_forward_hwmap() {
        let silo_qsv_args = [
            "-hide_banner",
            "-loglevel",
            "error",
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128,driver=iHD,kernel_driver=i915,vendor_id=0x8086",
            "-init_hw_device",
            "qsv=qs@va",
            "-filter_hw_device",
            "va",
            "-hwaccel",
            "vaapi",
            "-hwaccel_output_format",
            "vaapi",
            "-noautorotate",
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "h264_qsv",
            "-preset",
            "veryfast",
            "-async_depth",
            "1",
            "-bf",
            "0",
            "-look_ahead",
            "0",
            "-global_quality",
            "23",
            "-vf",
            "scale_vaapi=w=-2:h=720:format=nv12,hwmap=derive_device=qsv:mode=read+write,format=qsv",
            "-sc_threshold",
            "0",
            "-forced_idr",
            "1",
            "-f",
            "hls",
            "-hls_segment_type",
            "fmp4",
            "-hls_segment_options",
            "movflags=+frag_discont",
            "-hls_segment_filename",
            "/var/cache/silo/transcode/sess1/seg_%05d.m4s",
            "/var/cache/silo/transcode/sess1/stream.m3u8",
        ];

        let cap = required_capability(&silo_qsv_args);
        assert_eq!(cap.hwaccel, Some(HwAccel::Qsv));
        assert_eq!(cap.encoder.as_deref(), Some("h264_qsv"));
        assert!(cap.required_hwaccels.contains(&HwAccel::Qsv));
        assert!(cap.required_hwaccels.contains(&HwAccel::Vaapi));

        let adapted = adapt_args_for_backend(
            &silo_qsv_args,
            AdaptedTargetBackend::Vaapi,
            Some("/dev/dri/renderD129"),
        )
        .expect("Silo QSV -> VAAPI adaptation must succeed");

        assert!(adapted.contains(&"vaapi=va:/dev/dri/renderD129".to_string()));
        assert!(!adapted.iter().any(|a| a.contains("driver=iHD")));
        assert!(!adapted.iter().any(|a| a.contains("kernel_driver=")));
        assert!(!adapted.iter().any(|a| a.contains("vendor_id=")));
        assert!(!adapted.iter().any(|a| a.contains("qsv=qs@va")));
        assert!(!adapted.contains(&"-forced_idr".to_string()));
        assert!(!adapted.contains(&"-preset".to_string()));
        assert!(!adapted.contains(&"-async_depth".to_string()));
        assert!(!adapted.contains(&"-look_ahead".to_string()));
        assert!(adapted.contains(&"h264_vaapi".to_string()));
        assert!(adapted.contains(&"-qp".to_string()));
        assert!(!adapted.contains(&"-global_quality".to_string()));

        let vf_idx = adapted.iter().position(|a| a == "-vf").expect("-vf");
        assert_eq!(
            adapted[vf_idx + 1],
            "scale_vaapi=w=-2:h=720:format=nv12,format=vaapi"
        );

        // Pad preservation when dropping forward hwmap=derive_device=qsv in filter_complex.
        let padded = translate_filtergraph_qsv_to_vaapi(
            "[0:v]scale_vaapi=format=nv12,hwmap=derive_device=qsv[vout]",
        )
        .unwrap();
        assert_eq!(padded, "[0:v]scale_vaapi=format=nv12[vout]");

        // Reverse hwmap=derive_device=qsv:reverse=1 (e.g. OpenCL -> QSV) must still rewrite, not drop.
        let reversed = translate_filtergraph_qsv_to_vaapi(
            "hwmap=derive_device=opencl,tonemap_opencl=format=nv12,hwmap=derive_device=qsv:reverse=1,format=qsv",
        )
        .unwrap();
        assert_eq!(
            reversed,
            "hwmap=derive_device=opencl,tonemap_opencl=format=nv12,hwmap=derive_device=vaapi:reverse=1,format=vaapi"
        );
    }

    #[test]
    fn silo_nvenc_to_cpu_strips_rc_cq_and_rc_lookahead() {
        let silo_nvenc_args = [
            "-hide_banner",
            "-loglevel",
            "error",
            "-hwaccel",
            "cuda",
            "-hwaccel_output_format",
            "cuda",
            "-noautorotate",
            "-hwaccel_device",
            "0",
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "hevc_nvenc",
            "-rc:v",
            "vbr",
            "-preset",
            "p2",
            "-rc-lookahead",
            "0",
            "-cq:v",
            "28",
            "-b:v",
            "0",
            "-vf",
            "scale_cuda=w=-2:h=720:format=nv12",
            "-f",
            "hls",
            "/var/cache/silo/transcode/sess1/stream.m3u8",
        ];

        let adapted = adapt_args_for_backend(&silo_nvenc_args, AdaptedTargetBackend::Cpu, None)
            .expect("Silo NVENC -> CPU adaptation must succeed");

        assert!(adapted.contains(&"libx265".to_string()));
        assert!(!adapted.contains(&"-rc:v".to_string()));
        assert!(!adapted.contains(&"vbr".to_string()));
        assert!(!adapted.contains(&"-cq:v".to_string()));
        assert!(!adapted.contains(&"28".to_string()));
        assert!(!adapted.contains(&"-rc-lookahead".to_string()));
        let preset_idx = adapted
            .iter()
            .position(|a| a == "-preset")
            .expect("-preset");
        assert_eq!(adapted[preset_idx + 1], "veryfast");
        let vf_idx = adapted.iter().position(|a| a == "-vf").expect("-vf");
        assert_eq!(adapted[vf_idx + 1], "scale=w=-2:h=720,format=yuv420p");
    }

    #[test]
    fn silo_dispatcher_force_local_classification_and_output_roots() {
        let exported = ["/var/cache/jellyfin", "/var/cache/silo"];

        // 1. Silo PrepareFile writes outside exported roots -> force local.
        let prepare_file = [
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-progress",
            "pipe:1",
            "-nostats",
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
            "-y",
            "/var/lib/silo/downloads/dl-123.part",
        ];
        assert_eq!(
            extract_output_paths(&prepare_file),
            vec!["/var/lib/silo/downloads/dl-123.part".to_string()]
        );
        assert_eq!(
            first_output_path_outside_roots(&prepare_file, "/var/lib/silo", &exported).as_deref(),
            Some("/var/lib/silo/downloads/dl-123.part")
        );
        assert!(
            dispatcher_force_local_reason(&prepare_file, "/var/lib/silo", &exported)
                .is_some_and(|r| r.contains("/var/lib/silo/downloads/dl-123.part"))
        );

        // 2. Silo progressive HTTP remux (-c:v copy -c:a aac -> pipe:1) -> force local.
        let http_remux = [
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
            "/srv/media/movie.mkv",
            "-map_metadata",
            "-1",
            "-map",
            "0:V:0",
            "-map",
            "0:a:0?",
            "-c:v",
            "copy",
            "-c:a",
            "aac",
            "-aac_coder",
            "fast",
            "-f",
            "mp4",
            "-movflags",
            "delay_moov+default_base_moof",
            "-frag_duration",
            "500000",
            "pipe:1",
        ];
        assert!(is_local_only_pipe_or_copy_job(&http_remux));
        assert!(dispatcher_force_local_reason(&http_remux, "/var/lib/silo", &exported).is_some());

        // 3. Silo streaming subtitle extraction (webvtt -> pipe:1) -> force local.
        let subtitle_stream = [
            "-y",
            "-ss",
            "12.5",
            "-seek_timestamp",
            "1",
            "-i",
            "/srv/media/movie.mkv",
            "-map",
            "0:s:0",
            "-c:s",
            "webvtt",
            "-flush_packets",
            "1",
            "-f",
            "webvtt",
            "pipe:1",
        ];
        assert!(is_local_only_pipe_or_copy_job(&subtitle_stream));
        assert!(
            dispatcher_force_local_reason(&subtitle_stream, "/var/lib/silo", &exported).is_some()
        );

        // 4. Silo DV RPU probe (-c:v copy ... -f null -) -> force local.
        let dovi_rpu_probe = [
            "-i",
            "/srv/media/dv.mkv",
            "-t",
            "5",
            "-map",
            "0:v:0",
            "-c:v",
            "copy",
            "-bsf:v",
            "dovi_rpu=strip=1,filter_units=remove_types=62",
            "-f",
            "null",
            "-",
        ];
        assert!(is_local_only_pipe_or_copy_job(&dovi_rpu_probe));
        assert!(
            dispatcher_force_local_reason(&dovi_rpu_probe, "/var/lib/silo", &exported).is_some()
        );

        // 5. Silo HLS fMP4 VOD transcode writing inside /var/cache/silo/transcode -> offload OK!
        let silo_hls = [
            "-hide_banner",
            "-loglevel",
            "error",
            "-hwaccel",
            "vaapi",
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "h264_vaapi",
            "-f",
            "hls",
            "-hls_segment_type",
            "fmp4",
            "-hls_segment_options",
            "movflags=+frag_discont",
            "-hls_segment_filename",
            "/var/cache/silo/transcode/s1/seg_%05d.m4s",
            "/var/cache/silo/transcode/s1/stream.m3u8",
        ];
        assert!(!is_local_only_pipe_or_copy_job(&silo_hls));
        assert_eq!(
            dispatcher_force_local_reason(&silo_hls, "/var/cache/silo/transcode/s1", &exported),
            None
        );

        // 6. Silo trickplay sprite sheets (-vf ... -f rawvideo pipe:1) -> offload OK!
        let trickplay = [
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "repeat+info",
            "-skip_frame:v",
            "nokey",
            "-protocol_whitelist",
            "file,pipe",
            "-f",
            "concat",
            "-safe",
            "0",
            "-auto_convert",
            "0",
            "-i",
            "pipe:0",
            "-map",
            "0:V:0",
            "-an",
            "-sn",
            "-dn",
            "-vf",
            "scale=320:-2",
            "-fps_mode",
            "passthrough",
            "-pix_fmt",
            "yuv420p",
            "-f",
            "rawvideo",
            "pipe:1",
        ];
        assert!(!is_probe(&trickplay));
        assert!(!is_local_only_pipe_or_copy_job(&trickplay));
        assert_eq!(
            dispatcher_force_local_reason(&trickplay, "/var/lib/silo", &exported),
            None
        );

        // 7. Silo Whisper ASR chunking writing to /var/cache/silo/af-tmp -> offload OK!
        let asr_chunks = [
            "-i",
            "/srv/media/movie.mkv",
            "-vn",
            "-sn",
            "-dn",
            "-map",
            "0:a:0",
            "-ac",
            "1",
            "-ar",
            "16000",
            "-c:a",
            "pcm_s16le",
            "-f",
            "segment",
            "-segment_time",
            "600",
            "-segment_list",
            "/var/cache/silo/af-tmp/silo-asr-1/segments.csv",
            "-segment_list_type",
            "csv",
            "-y",
            "/var/cache/silo/af-tmp/silo-asr-1/chunk%05d.wav",
        ];
        assert!(!is_probe(&asr_chunks));
        assert!(!is_local_only_pipe_or_copy_job(&asr_chunks));
        assert_eq!(
            dispatcher_force_local_reason(&asr_chunks, "/var/lib/silo", &exported),
            None
        );

        // 8. Network URL smuggled via -dump_attachment:N must be blocked by SSRF check.
        let dump_attachment_ssrf = [
            "-y",
            "-dump_attachment:0",
            "http://169.254.169.254/latest/meta-data/",
            "-i",
            "/srv/media/movie.mkv",
            "-f",
            "null",
            "-",
        ];
        assert!(has_network_input(&dump_attachment_ssrf));
        assert!(validate_worker_args(&dump_attachment_ssrf).is_err());
    }

    #[test]
    fn jellyfin_fmp4_hls_relative_init_resolves_against_playlist_dir_not_cwd() {
        let jf_roots = ["/var/cache/jellyfin"];

        // Real Jellyfin fMP4 HLS transcode: cwd is '/' or '/var/lib/jellyfin' (outside cache root),
        // -hls_fmp4_init_filename is relative, playlist & segments are absolute under /var/cache/jellyfin/transcodes.
        let jellyfin_fmp4_hls = [
            "-analyzeduration",
            "200M",
            "-probesize",
            "1G",
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128,driver=iHD",
            "-filter_hw_device",
            "va",
            "-hwaccel",
            "vaapi",
            "-hwaccel_output_format",
            "vaapi",
            "-i",
            "file:/srv/media/movies/4k_hdr.mkv",
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
            "-codec:v:0",
            "h264_vaapi",
            "-codec:a:0",
            "aac",
            "-f",
            "hls",
            "-hls_time",
            "6",
            "-hls_segment_type",
            "fmp4",
            "-hls_fmp4_init_filename",
            "ea514d9f1234-1.mp4",
            "-hls_segment_filename",
            "/var/cache/jellyfin/transcodes/ea514d9f1234%d.mp4",
            "-y",
            "/var/cache/jellyfin/transcodes/ea514d9f1234.m3u8",
        ];

        assert_eq!(
            first_output_path_outside_roots(&jellyfin_fmp4_hls, "/", &jf_roots),
            None
        );
        assert_eq!(
            first_output_path_outside_roots(&jellyfin_fmp4_hls, "/var/lib/jellyfin", &jf_roots),
            None
        );
        assert_eq!(
            dispatcher_force_local_reason(&jellyfin_fmp4_hls, "/", &jf_roots),
            None
        );
        assert_eq!(first_cwd_relative_output_path(&jellyfin_fmp4_hls), None);

        // Traversal via ../ in -hls_fmp4_init_filename must fail closed.
        let escaped_init = [
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "-f",
            "hls",
            "-hls_segment_type",
            "fmp4",
            "-hls_fmp4_init_filename",
            "../escape.mp4",
            "/var/cache/jellyfin/transcodes/ea514d.m3u8",
        ];
        assert!(first_output_path_outside_roots(&escaped_init, "/", &jf_roots).is_some());
        assert_eq!(
            first_cwd_relative_output_path(&escaped_init).as_deref(),
            Some("../escape.mp4")
        );

        // FFmpeg resolves relative -hls_segment_filename against cwd (NOT the playlist dir),
        // so relative -hls_segment_filename with cwd="/" must fail both checks.
        let rel_segment = [
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "-f",
            "hls",
            "-hls_segment_filename",
            "seg%03d.ts",
            "/var/cache/jellyfin/transcodes/out.m3u8",
        ];
        assert_eq!(
            first_output_path_outside_roots(&rel_segment, "/", &jf_roots).as_deref(),
            Some("/seg%03d.ts")
        );
        assert_eq!(
            first_cwd_relative_output_path(&rel_segment).as_deref(),
            Some("seg%03d.ts")
        );

        // Relative -hls_fmp4_init_filename with a relative playlist depends on cwd -> rejected when cwd is '/'.
        let rel_playlist = [
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "-f",
            "hls",
            "-hls_segment_type",
            "fmp4",
            "-hls_fmp4_init_filename",
            "init.mp4",
            "stream.m3u8",
        ];
        assert!(first_output_path_outside_roots(&rel_playlist, "/", &jf_roots).is_some());
        assert!(first_cwd_relative_output_path(&rel_playlist).is_some());

        // Multi-output argv: -hls_fmp4_init_filename binds to its following positional output, not a later one.
        let multi_out = [
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "-f",
            "hls",
            "-hls_segment_type",
            "fmp4",
            "-hls_fmp4_init_filename",
            "init.mp4",
            "/tmp/outside/stream.m3u8",
            "/var/cache/jellyfin/transcodes/second.mp4",
        ];
        assert_eq!(
            first_output_path_outside_roots(&multi_out, "/", &jf_roots).as_deref(),
            Some("/tmp/outside/init.mp4")
        );
    }

    #[test]
    fn output_confinement_blocks_progress_passlogfile_tee_file_localhost_and_wrappers() {
        let silo_roots = ["/var/cache/silo"];
        let silo_cwd = "/var/cache/silo/transcode";

        // 1. -progress targeting another app's cache is blocked; -progress pipe:1 stays allowed.
        let progress_bypass = [
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "-progress",
            "/var/cache/jellyfin/pwn.txt",
            "/var/cache/silo/transcode/ok.mp4",
        ];
        assert_eq!(
            first_output_path_outside_roots(&progress_bypass, silo_cwd, &silo_roots).as_deref(),
            Some("/var/cache/jellyfin/pwn.txt")
        );
        let progress_pipe = [
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "-progress",
            "pipe:1",
            "/var/cache/silo/transcode/ok.mp4",
        ];
        assert_eq!(
            first_output_path_outside_roots(&progress_pipe, silo_cwd, &silo_roots),
            None
        );

        // 2. -passlogfile and -passlogfile:v targeting another app are blocked.
        let passlogfile = [
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "-passlogfile",
            "/var/cache/jellyfin/pwn",
            "/var/cache/silo/transcode/ok.mp4",
        ];
        assert_eq!(
            first_output_path_outside_roots(&passlogfile, silo_cwd, &silo_roots).as_deref(),
            Some("/var/cache/jellyfin/pwn")
        );
        let passlogfile_stream = [
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "-passlogfile:v",
            "/var/cache/jellyfin/pwn_v",
            "/var/cache/silo/transcode/ok.mp4",
        ];
        assert_eq!(
            first_output_path_outside_roots(&passlogfile_stream, silo_cwd, &silo_roots).as_deref(),
            Some("/var/cache/jellyfin/pwn_v")
        );

        // 3. -report and -vstats write into cwd -> blocked when cwd is outside roots or clamped.
        let report_flag = [
            "-report",
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "/var/cache/silo/transcode/ok.mp4",
        ];
        assert_eq!(
            first_output_path_outside_roots(&report_flag, "/var/lib/silo", &silo_roots).as_deref(),
            Some("/var/lib/silo/ffmpeg-report.log")
        );
        assert_eq!(
            first_cwd_relative_output_path(&report_flag).as_deref(),
            Some("ffmpeg-report.log")
        );

        let vstats_flag = [
            "-vstats",
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "/var/cache/silo/transcode/ok.mp4",
        ];
        assert_eq!(
            first_output_path_outside_roots(&vstats_flag, "/var/lib/silo", &silo_roots).as_deref(),
            Some("/var/lib/silo/vstats.log")
        );
        assert_eq!(
            first_cwd_relative_output_path(&vstats_flag).as_deref(),
            Some("vstats.log")
        );

        // 4. -f tee slaves (single, multi-slave, file-writing slave option, malformed bracket).
        let tee_single = [
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "-f",
            "tee",
            "[f=mpegts]/var/cache/jellyfin/pwn.ts",
        ];
        assert_eq!(
            first_output_path_outside_roots(&tee_single, silo_cwd, &silo_roots).as_deref(),
            Some("/var/cache/jellyfin/pwn.ts")
        );

        let tee_multi = [
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "-f",
            "tee",
            "[f=mpegts]/var/cache/silo/transcode/ok.ts|[f=mpegts]/var/cache/jellyfin/pwn.ts",
        ];
        assert_eq!(
            first_output_path_outside_roots(&tee_multi, silo_cwd, &silo_roots).as_deref(),
            Some("/var/cache/jellyfin/pwn.ts")
        );

        let tee_nested_opt = [
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "-f",
            "tee",
            "[f=hls:hls_segment_filename=/var/cache/jellyfin/pwn%d.ts]/var/cache/silo/transcode/ok.m3u8",
        ];
        assert_eq!(
            first_output_path_outside_roots(&tee_nested_opt, silo_cwd, &silo_roots).as_deref(),
            Some("/var/cache/jellyfin/pwn%d.ts")
        );

        let tee_malformed = [
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "-f",
            "tee",
            "[f=mpegts/var/cache/jellyfin/pwn.ts",
        ];
        assert!(first_output_path_outside_roots(&tee_malformed, silo_cwd, &silo_roots).is_some());

        // 5. file://localhost/ (case-insensitive) and remote file://host/
        let file_localhost_outside = [
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "file://localhost/var/cache/jellyfin/pwn.ts",
        ];
        assert_eq!(
            first_output_path_outside_roots(&file_localhost_outside, silo_cwd, &silo_roots)
                .as_deref(),
            Some("/var/cache/jellyfin/pwn.ts")
        );
        let file_localhost_upper = [
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "FILE://LOCALHOST/var/cache/jellyfin/pwn.ts",
        ];
        assert_eq!(
            first_output_path_outside_roots(&file_localhost_upper, silo_cwd, &silo_roots)
                .as_deref(),
            Some("/var/cache/jellyfin/pwn.ts")
        );
        let file_localhost_inside = [
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "file://localhost/var/cache/silo/transcode/ok.ts",
        ];
        assert_eq!(
            first_output_path_outside_roots(&file_localhost_inside, silo_cwd, &silo_roots),
            None
        );
        let file_other_host = [
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "file://otherhost/var/cache/silo/transcode/ok.ts",
        ];
        assert!(first_output_path_outside_roots(&file_other_host, silo_cwd, &silo_roots).is_some());

        // 6. Wrapper & unknown protocol outputs fail closed even when cwd is inside allowed roots.
        for wrapped in [
            "cache:/var/cache/jellyfin/pwn.ts",
            "async:/var/cache/jellyfin/pwn.ts",
            "crypto:/var/cache/jellyfin/pwn.ts",
            "subfile:/var/cache/jellyfin/pwn.ts",
            "subfile,,start,0,end,1024,,:/var/cache/jellyfin/pwn.ts",
            "concat:/var/cache/silo/transcode/a.ts|/var/cache/jellyfin/pwn.ts",
            "crypto+file:/var/cache/jellyfin/pwn.ts",
            "unknownproto:/var/cache/silo/transcode/a.ts",
        ] {
            let args = ["-i", "/srv/media/movie.mkv", "-c:v", "libx264", wrapped];
            assert!(
                first_output_path_outside_roots(&args, silo_cwd, &silo_roots).is_some(),
                "wrapped output {wrapped} must fail closed"
            );
            assert!(
                first_cwd_relative_output_path(&args).is_some(),
                "wrapped output {wrapped} must be rejected when cwd is clamped"
            );
        }
    }

    #[test]
    fn extract_referenced_paths_covers_inputs_filters_options_outputs_and_traversal() {
        let args = [
            "-i",
            "cache:file://localhost/var/cache/silo/../jellyfin/transcodes/seg.ts",
            "-i",
            "concat:/srv/media/a.mkv|subfile,,start,0,,:/var/lib/jellyfin/config/system.xml",
            "-i",
            "../jellyfin/af-tmp/rel.mkv",
            "-filter_complex_script",
            "/var/lib/jellyfin/script.txt",
            "-attach",
            "/etc/silo/silo.env",
            "-vf",
            "drawtext=textfile='/var/lib/jellyfin/secret.txt':fontfile=/var/cache/jellyfin/font.ttf,subtitles=filename='/var/cache/jellyfin/sub.ass':fontsdir='/var/cache/jellyfin/fonts',movie=/var/cache/jellyfin/overlay.mp4",
            "-progress",
            "/var/cache/jellyfin/prog.txt",
            "-passlogfile",
            "/var/cache/jellyfin/pass",
            "-f",
            "hls",
            "-hls_segment_type",
            "fmp4",
            "-hls_fmp4_init_filename",
            "init.mp4",
            "/var/cache/silo/transcode/s1/stream.m3u8",
        ];

        let resolved = extract_referenced_paths(&args, "/var/cache/silo");
        for expected in [
            "/var/cache/jellyfin/transcodes/seg.ts",
            "/srv/media/a.mkv",
            "/var/lib/jellyfin/config/system.xml",
            "/var/cache/jellyfin/af-tmp/rel.mkv",
            "/var/lib/jellyfin/script.txt",
            "/etc/silo/silo.env",
            "/var/lib/jellyfin/secret.txt",
            "/var/cache/jellyfin/font.ttf",
            "/var/cache/jellyfin/sub.ass",
            "/var/cache/jellyfin/fonts",
            "/var/cache/jellyfin/overlay.mp4",
            "/var/cache/jellyfin/prog.txt",
            "/var/cache/jellyfin/pass",
            "/var/cache/silo/transcode/s1/init.mp4",
            "/var/cache/silo/transcode/s1/stream.m3u8",
        ] {
            assert!(
                resolved.iter().any(|p| p == expected),
                "expected '{expected}' in {resolved:?}"
            );
        }

        // extract_all_referenced_paths (no cwd) still normalizes absolute paths and returns relative as-is.
        let no_cwd = extract_all_referenced_paths(&args);
        assert!(no_cwd
            .iter()
            .any(|p| p == "/var/cache/jellyfin/transcodes/seg.ts"));
        assert!(no_cwd.iter().any(|p| p == "../jellyfin/af-tmp/rel.mkv"));
        assert!(no_cwd
            .iter()
            .any(|p| p == "/var/cache/silo/transcode/s1/init.mp4"));

        // -f lavfi -i movie=... extracts the embedded file path, while -f lavfi -i color=... emits none.
        let lavfi_movie = [
            "-f",
            "lavfi",
            "-i",
            "movie=/var/lib/jellyfin/config/system.xml",
            "-f",
            "null",
            "-",
        ];
        assert_eq!(
            extract_referenced_paths(&lavfi_movie, "/var/cache/silo"),
            vec!["/var/lib/jellyfin/config/system.xml".to_string()]
        );

        let lavfi_color = [
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=64x64:d=1",
            "-f",
            "rawvideo",
            "pipe:1",
        ];
        assert!(extract_referenced_paths(&lavfi_color, "/var/cache/silo").is_empty());
    }

    #[test]
    fn option_takes_value_inverted_classification_matches_ffmpeg_fftools() {
        // Value-less fftools options (including -no<bool> negations and :stream_spec forms).
        for valueless in [
            "-y",
            "-noy",
            "-n",
            "-non",
            "-nostdin",
            "-stdin",
            "-hide_banner",
            "-nohide_banner",
            "-stats",
            "-nostats",
            "-shortest",
            "-noshortest",
            "-copyts",
            "-nocopyts",
            "-start_at_zero",
            "-nostart_at_zero",
            "-vn",
            "-novn",
            "-an",
            "-noan",
            "-sn",
            "-nosn",
            "-dn",
            "-nodn",
            "-re",
            "-nore",
            "-benchmark",
            "-nobenchmark",
            "-benchmark_all",
            "-nobenchmark_all",
            "-xerror",
            "-noxerror",
            "-ignore_unknown",
            "-noignore_unknown",
            "-copy_unknown",
            "-nocopy_unknown",
            "-recast_media",
            "-norecast_media",
            "-accurate_seek",
            "-noaccurate_seek",
            "-autorotate",
            "-noautorotate",
            "-autorotate:v:0",
            "-noautorotate:v:0",
            "-autoscale",
            "-noautoscale",
            "-noautoscale:v:0",
            "-fix_sub_duration",
            "-nofix_sub_duration",
            "-fix_sub_duration:s:0",
            "-fix_sub_duration_heartbeat",
            "-dump",
            "-nodump",
            "-hex",
            "-nohex",
            "-debug_ts",
            "-nodebug_ts",
            "-bitexact",
            "-nobitexact",
            "-find_stream_info",
            "-nofind_stream_info",
            "-auto_conversion_filters",
            "-noauto_conversion_filters",
            "-copyinkf",
            "-nocopyinkf",
            "-copyinkf:v:0",
            "-display_hflip",
            "-display_vflip",
            "-force_fps",
            "-force_fps:v:0",
            "-report",
            "-vstats",
            "-qphist",
            "-version",
            "-h",
            "--help",
        ] {
            assert!(
                !option_takes_value(valueless),
                "expected '{valueless}' to be classified as value-less"
            );
        }

        // Non-flags, double-dash flags, and inline `=` assignments never consume a following token.
        for non_flag in [
            "",
            "-",
            "--",
            "--exit-code=42",
            "--sleep-pid-file=/tmp/rev.pid",
            "-protocol_whitelist=file,pipe",
            "/var/cache/jellyfin/transcodes/out.m3u8",
            "expr:gte(t,n_forced*3)",
        ] {
            assert!(
                !option_takes_value(non_flag),
                "expected '{non_flag}' to return false"
            );
        }

        // Value-taking fftools options, stream-specifier variants, AVOptions, and -/ file options.
        for value_taking in [
            "-force_key_frames:0",
            "-x264opts:0",
            "-sc_threshold:v:0",
            "-crf",
            "-crf:v:0",
            "-rc_mode:v:0",
            "-ac:a:0",
            "-ab:a:0",
            "-flags:v",
            "-sei",
            "-forced-idr",
            "-forced_idr",
            "-look_ahead",
            "-b_depth",
            "-idr_interval",
            "-tier",
            "-tier:v:0",
            "-spatial_aq",
            "-temporal_aq",
            "-multipass",
            "-no-scenecut",
            "-a53cc",
            "-strict_gop",
            "-low_power",
            "-async_depth",
            "-hls_allow_cache",
            "-hls_base_url",
            "-hls_start_number_source",
            "-hls_fmp4_init_resend",
            "-apad",
            "-seek_timestamp",
            "-reinit_filter",
            "-copypriorss",
            "-copytb",
            "-drop_changed",
            "-drop_changed:v:0",
            "-print_graphs_file",
            "-reconnect",
            "-reconnect_streamed",
            "-reconnect_at_eof",
            "-reconnect_on_network_error",
            "-/filter_complex",
            "-/y",
            "-noreport",
            "-novstats",
            "-some_future_codec_opt:v:0",
        ] {
            assert!(
                option_takes_value(value_taking),
                "expected '{value_taking}' to be classified as value-taking"
            );
        }
    }

    #[test]
    fn realistic_jellyfin_10_10_and_silo_hls_argv_path_extraction_and_fail_closed() {
        let jf_roots = ["/var/cache/jellyfin"];
        let silo_roots = ["/var/cache/silo"];

        // 1. Jellyfin 10.10 software libx264 HLS fMP4 (with stream-specifier flags & relative init).
        let jf_x264 = [
            "-analyzeduration",
            "200M",
            "-probesize",
            "1G",
            "-fflags",
            "+genpts",
            "-i",
            "file:/media/Movies/x.mkv",
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
            "-threads",
            "0",
            "-map",
            "0:0",
            "-map",
            "0:1",
            "-map",
            "-0:s",
            "-codec:v:0",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-preset",
            "veryfast",
            "-crf",
            "23",
            "-maxrate",
            "8000000",
            "-bufsize",
            "16000000",
            "-profile:v:0",
            "high",
            "-level",
            "41",
            "-x264opts:0",
            "subme=0:me_range=4:rc_lookahead=10:me=dia:no_chroma_me:8x8dct=0:partitions=none",
            "-force_key_frames:0",
            "expr:gte(t,n_forced*3)",
            "-sc_threshold:v:0",
            "0",
            "-vf",
            "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709,scale=trunc(min(max(iw\\,ih*a)\\,1920)/2)*2:trunc(ow/a/2)*2,format=yuv420p",
            "-codec:a:0",
            "aac",
            "-ac:a:0",
            "2",
            "-ab:a:0",
            "256000",
            "-copyts",
            "-avoid_negative_ts",
            "disabled",
            "-max_muxing_queue_size",
            "2048",
            "-f",
            "hls",
            "-max_delay",
            "5000000",
            "-hls_time",
            "3",
            "-hls_segment_type",
            "fmp4",
            "-hls_fmp4_init_filename",
            "ea514d9f1234-1.mp4",
            "-start_number",
            "0",
            "-hls_segment_filename",
            "/var/cache/jellyfin/transcodes/ea514d9f1234%d.mp4",
            "-hls_playlist_type",
            "vod",
            "-hls_list_size",
            "0",
            "-y",
            "/var/cache/jellyfin/transcodes/ea514d9f1234.m3u8",
        ];
        assert_eq!(
            extract_output_paths(&jf_x264),
            vec![
                "ea514d9f1234-1.mp4".to_string(),
                "/var/cache/jellyfin/transcodes/ea514d9f1234%d.mp4".to_string(),
                "/var/cache/jellyfin/transcodes/ea514d9f1234.m3u8".to_string(),
            ]
        );
        assert_eq!(
            first_output_path_outside_roots(&jf_x264, "/", &jf_roots),
            None
        );
        assert_eq!(
            dispatcher_force_local_reason(&jf_x264, "/", &jf_roots),
            None
        );
        assert_eq!(first_cwd_relative_output_path(&jf_x264), None);
        let jf_x264_refs = extract_referenced_paths(&jf_x264, "/");
        assert!(jf_x264_refs.contains(&"/media/Movies/x.mkv".to_string()));
        assert!(
            jf_x264_refs.contains(&"/var/cache/jellyfin/transcodes/ea514d9f1234-1.mp4".to_string())
        );
        assert!(!jf_x264_refs.iter().any(|p| p.contains("expr:gte")));
        assert!(!jf_x264_refs.iter().any(|p| p.contains("subme=0")));

        // 2. Jellyfin 10.10 VA-API hevc_vaapi HDR tonemap HLS fMP4 (with -rc_mode:v:0, -sei -a53_cc,
        //    -async_depth, -low_power, and extra HLS flags between -hls_fmp4_init_filename and .m3u8).
        let jf_vaapi = [
            "-analyzeduration",
            "200M",
            "-probesize",
            "1G",
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128,driver=iHD",
            "-filter_hw_device",
            "va",
            "-hwaccel",
            "vaapi",
            "-hwaccel_output_format",
            "vaapi",
            "-i",
            "file:/media/Movies/4k_hdr.mkv",
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
            "-threads",
            "0",
            "-map",
            "0:0",
            "-map",
            "0:1",
            "-map",
            "-0:s",
            "-codec:v:0",
            "hevc_vaapi",
            "-rc_mode:v:0",
            "VBR",
            "-async_depth",
            "4",
            "-low_power",
            "1",
            "-b:v",
            "8000000",
            "-maxrate",
            "8000000",
            "-bufsize",
            "16000000",
            "-profile:v:0",
            "main",
            "-level",
            "120",
            "-sei",
            "-a53_cc",
            "-force_key_frames:0",
            "expr:gte(t,n_forced*3)",
            "-vf",
            "setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc,tonemap_vaapi=format=nv12:p=bt709:t=bt709:m=bt709:extra_frames=6,scale_vaapi=w=1920:h=1080:format=nv12",
            "-codec:a:0",
            "aac",
            "-ac:a:0",
            "2",
            "-ab:a:0",
            "256000",
            "-copyts",
            "-avoid_negative_ts",
            "disabled",
            "-max_muxing_queue_size",
            "2048",
            "-f",
            "hls",
            "-max_delay",
            "5000000",
            "-hls_time",
            "3",
            "-hls_segment_type",
            "fmp4",
            "-hls_fmp4_init_filename",
            "vaapi99-1.mp4",
            "-hls_allow_cache",
            "0",
            "-hls_fmp4_init_resend",
            "1",
            "-start_number",
            "0",
            "-hls_segment_filename",
            "/var/cache/jellyfin/transcodes/vaapi99%d.mp4",
            "-hls_playlist_type",
            "vod",
            "-hls_list_size",
            "0",
            "-y",
            "/var/cache/jellyfin/transcodes/vaapi99.m3u8",
        ];
        assert_eq!(
            extract_output_paths(&jf_vaapi),
            vec![
                "vaapi99-1.mp4".to_string(),
                "/var/cache/jellyfin/transcodes/vaapi99%d.mp4".to_string(),
                "/var/cache/jellyfin/transcodes/vaapi99.m3u8".to_string(),
            ]
        );
        assert_eq!(
            first_output_path_outside_roots(&jf_vaapi, "/", &jf_roots),
            None
        );
        assert_eq!(
            dispatcher_force_local_reason(&jf_vaapi, "/", &jf_roots),
            None
        );
        assert_eq!(first_cwd_relative_output_path(&jf_vaapi), None);

        // 3. Jellyfin 10.10 QSV HLS fMP4 with -forced-idr, -look_ahead, -b_depth, -idr_interval,
        //    -tier:v:0, -crf:v:0, and OpenCL HDR tonemapping.
        let jf_qsv = [
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128,driver=iHD",
            "-init_hw_device",
            "qsv=qs@va",
            "-init_hw_device",
            "opencl=ocl@va",
            "-filter_hw_device",
            "qs",
            "-hwaccel",
            "qsv",
            "-hwaccel_output_format",
            "qsv",
            "-i",
            "file:/media/Movies/4k_hdr.mkv",
            "-codec:v:0",
            "hevc_qsv",
            "-forced-idr",
            "1",
            "-look_ahead",
            "1",
            "-b_depth",
            "1",
            "-idr_interval",
            "0",
            "-tier:v:0",
            "main",
            "-refs:0",
            "3",
            "-bf:0",
            "2",
            "-crf:v:0",
            "23",
            "-force_key_frames:0",
            "expr:gte(t,n_forced*3)",
            "-vf",
            "hwmap=derive_device=opencl,tonemap_opencl=format=nv12:p=bt709:t=bt709:m=bt709:tonemap=bt2390,hwmap=derive_device=qsv:reverse=1:extra_hw_frames=16,format=qsv",
            "-codec:a:0",
            "aac",
            "-ac:a:0",
            "2",
            "-ab:a:0",
            "256000",
            "-f",
            "hls",
            "-hls_segment_type",
            "fmp4",
            "-hls_fmp4_init_filename",
            "qsv77-1.mp4",
            "-hls_segment_filename",
            "/var/cache/jellyfin/transcodes/qsv77%d.mp4",
            "-y",
            "/var/cache/jellyfin/transcodes/qsv77.m3u8",
        ];
        assert_eq!(
            extract_output_paths(&jf_qsv),
            vec![
                "qsv77-1.mp4".to_string(),
                "/var/cache/jellyfin/transcodes/qsv77%d.mp4".to_string(),
                "/var/cache/jellyfin/transcodes/qsv77.m3u8".to_string(),
            ]
        );
        assert_eq!(
            first_output_path_outside_roots(&jf_qsv, "/", &jf_roots),
            None
        );
        assert_eq!(dispatcher_force_local_reason(&jf_qsv, "/", &jf_roots), None);
        assert_eq!(first_cwd_relative_output_path(&jf_qsv), None);

        // 4. Jellyfin 10.10 NVENC HLS fMP4 with -preset p1, -spatial_aq, -temporal_aq, -multipass,
        //    -no-scenecut, -forced-idr, -a53cc, -strict_gop, -tier, and subtitle burn-in with fontsdir.
        let jf_nvenc_sub = [
            "-init_hw_device",
            "cuda=cu:0",
            "-filter_hw_device",
            "cu",
            "-hwaccel",
            "cuda",
            "-hwaccel_output_format",
            "cuda",
            "-noautorotate",
            "-i",
            "file:/media/Movies/x.mkv",
            "-filter_complex",
            "[0:0]scale_cuda=1920:1080:format=yuv420p,hwdownload,format=yuv420p,subtitles=f='/media/x.mkv':si=0:fontsdir='/var/cache/jellyfin/attachments/att-42'[v]",
            "-map",
            "[v]",
            "-map",
            "0:1",
            "-codec:v:0",
            "h264_nvenc",
            "-preset",
            "p1",
            "-spatial_aq",
            "1",
            "-temporal_aq",
            "1",
            "-multipass",
            "qres",
            "-forced-idr",
            "1",
            "-no-scenecut",
            "1",
            "-a53cc",
            "0",
            "-strict_gop",
            "1",
            "-tier",
            "main",
            "-force_key_frames:0",
            "expr:gte(t,n_forced*3)",
            "-codec:a:0",
            "aac",
            "-ac:a:0",
            "2",
            "-ab:a:0",
            "256000",
            "-f",
            "hls",
            "-hls_segment_type",
            "fmp4",
            "-hls_fmp4_init_filename",
            "nvenc88-1.mp4",
            "-hls_segment_filename",
            "/var/cache/jellyfin/transcodes/nvenc88%d.mp4",
            "-hls_playlist_type",
            "vod",
            "-hls_list_size",
            "0",
            "-y",
            "/var/cache/jellyfin/transcodes/nvenc88.m3u8",
        ];
        assert_eq!(
            extract_output_paths(&jf_nvenc_sub),
            vec![
                "nvenc88-1.mp4".to_string(),
                "/var/cache/jellyfin/transcodes/nvenc88%d.mp4".to_string(),
                "/var/cache/jellyfin/transcodes/nvenc88.m3u8".to_string(),
            ]
        );
        assert_eq!(
            first_output_path_outside_roots(&jf_nvenc_sub, "/var/lib/jellyfin", &jf_roots),
            None
        );
        assert_eq!(
            dispatcher_force_local_reason(&jf_nvenc_sub, "/var/lib/jellyfin", &jf_roots),
            None
        );
        assert_eq!(first_cwd_relative_output_path(&jf_nvenc_sub), None);
        let nvenc_refs = extract_referenced_paths(&jf_nvenc_sub, "/var/lib/jellyfin");
        assert!(nvenc_refs.contains(&"/media/Movies/x.mkv".to_string()));
        assert!(nvenc_refs.contains(&"/media/x.mkv".to_string()));
        assert!(nvenc_refs.contains(&"/var/cache/jellyfin/attachments/att-42".to_string()));
        assert!(nvenc_refs.contains(&"/var/cache/jellyfin/transcodes/nvenc88-1.mp4".to_string()));

        // 5. Representative Silo HLS fMP4 + WebVTT sidecar cue output argv (from silo-src).
        let silo_hls = [
            "-hide_banner",
            "-loglevel",
            "error",
            "-hwaccel",
            "cuda",
            "-hwaccel_output_format",
            "cuda",
            "-noautorotate",
            "-fflags",
            "+genpts+fastseek",
            "-analyzeduration",
            "3000000",
            "-probesize",
            "5000000",
            "-flags:v",
            "+low_delay",
            "-i",
            "/srv/media/Movies/silo_movie.mkv",
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
            "-map",
            "0:V:0",
            "-map",
            "0:a:0?",
            "-sn",
            "-dn",
            "-copyts",
            "-avoid_negative_ts",
            "disabled",
            "-c:v",
            "h264_nvenc",
            "-rc:v",
            "vbr",
            "-preset",
            "p2",
            "-rc-lookahead",
            "0",
            "-cq:v",
            "23",
            "-b:v",
            "0",
            "-noautoscale",
            "-c:a",
            "aac",
            "-ac:a:0",
            "2",
            "-ab:a:0",
            "192000",
            "-sc_threshold",
            "0",
            "-force_key_frames",
            "expr:gte(t,n_forced*4)",
            "-forced_idr",
            "1",
            "-max_muxing_queue_size",
            "2048",
            "-max_delay",
            "5000000",
            "-f",
            "hls",
            "-hls_time",
            "4",
            "-hls_list_size",
            "5000",
            "-hls_segment_type",
            "fmp4",
            "-hls_flags",
            "independent_segments+temp_file",
            "-hls_segment_filename",
            "/var/cache/silo/transcode/sess42/seg_%05d.m4s",
            "-hls_segment_options",
            "movflags=+frag_discont",
            "/var/cache/silo/transcode/sess42/stream.m3u8",
            "-y",
            "-map",
            "0:s:0",
            "-c:s",
            "webvtt",
            "-flush_packets",
            "1",
            "-f",
            "webvtt",
            "/var/cache/silo/transcode/sess42/subtitles_0.vtt",
        ];
        assert_eq!(
            extract_output_paths(&silo_hls),
            vec![
                "/var/cache/silo/transcode/sess42/seg_%05d.m4s".to_string(),
                "/var/cache/silo/transcode/sess42/stream.m3u8".to_string(),
                "/var/cache/silo/transcode/sess42/subtitles_0.vtt".to_string(),
            ]
        );
        assert_eq!(
            first_output_path_outside_roots(
                &silo_hls,
                "/var/cache/silo/transcode/sess42",
                &silo_roots
            ),
            None
        );
        assert_eq!(
            dispatcher_force_local_reason(
                &silo_hls,
                "/var/cache/silo/transcode/sess42",
                &silo_roots
            ),
            None
        );
        assert_eq!(first_cwd_relative_output_path(&silo_hls), None);

        // 6. Genuine outside-root outputs are STILL caught — including after value-less flags
        //    and fail-closed after unrecognized flags before the final output token.
        for (label, outside_argv) in [
            (
                "after -y",
                vec![
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "-y",
                    "/tmp/outside.mp4",
                ],
            ),
            (
                "after -noautoscale",
                vec![
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "-noautoscale",
                    "/tmp/outside.mp4",
                ],
            ),
            (
                "after single unrecognized flag (final token fail-closed)",
                vec![
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "-unrecognized_future_bool",
                    "/tmp/outside.mp4",
                ],
            ),
            (
                "after two unrecognized flags (final token fail-closed)",
                vec![
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "-unrecognized_a",
                    "-unrecognized_b",
                    "/tmp/outside.mp4",
                ],
            ),
            (
                "after three unrecognized flags (final token fail-closed)",
                vec![
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "-unrecognized_a",
                    "-unrecognized_b",
                    "-unrecognized_c",
                    "/tmp/outside.mp4",
                ],
            ),
        ] {
            assert_eq!(
                first_output_path_outside_roots(&outside_argv, "/", &jf_roots).as_deref(),
                Some("/tmp/outside.mp4"),
                "outside-root output must be caught for case '{label}'"
            );
            assert!(
                dispatcher_force_local_reason(&outside_argv, "/", &jf_roots).is_some(),
                "dispatcher must force local for case '{label}'"
            );
            assert!(
                extract_referenced_paths(&outside_argv, "/")
                    .contains(&"/tmp/outside.mp4".to_string()),
                "referenced paths must include final output for case '{label}'"
            );
        }

        // Network URL as final token after an unrecognized flag still trips SSRF check.
        let ssrf_final = [
            "-i",
            "/media/Movies/x.mkv",
            "-c:v",
            "libx264",
            "-unrecognized_future_bool",
            "http://169.254.169.254/exfil",
        ];
        assert!(has_network_input(&ssrf_final));
        assert!(validate_worker_args(&ssrf_final).is_err());

        // FFmpeg 7 file-backed option `-/...` is extracted for cross-app & SSRF checks.
        let file_backed = [
            "-i",
            "/media/Movies/x.mkv",
            "-/filter_complex",
            "/var/cache/silo/secret.txt",
            "-c:v",
            "libx264",
            "/var/cache/jellyfin/transcodes/out.mp4",
        ];
        assert!(extract_referenced_paths(&file_backed, "/")
            .contains(&"/var/cache/silo/secret.txt".to_string()));
        let file_backed_ssrf = [
            "-i",
            "/media/Movies/x.mkv",
            "-/filter_complex",
            "http://169.254.169.254/filter",
            "-c:v",
            "libx264",
            "/var/cache/jellyfin/transcodes/out.mp4",
        ];
        assert!(has_network_input(&file_backed_ssrf));

        // FFmpeg 8 `-print_graphs_file` outside roots is caught by output confinement.
        let print_graphs_escape = [
            "-print_graphs_file",
            "/var/cache/silo/graph.json",
            "-i",
            "/media/Movies/x.mkv",
            "-c:v",
            "libx264",
            "/var/cache/jellyfin/transcodes/out.mp4",
        ];
        assert_eq!(
            first_output_path_outside_roots(&print_graphs_escape, "/", &jf_roots).as_deref(),
            Some("/var/cache/silo/graph.json")
        );
    }

    #[test]
    fn option_normalization_and_known_value_table_invariants() {
        assert_eq!(base_option_name("-f"), "-f");
        assert_eq!(base_option_name("-f:0"), "-f");
        assert_eq!(base_option_name("-progress:0"), "-progress");
        assert_eq!(base_option_name("-vstats_file:0"), "-vstats_file");
        assert_eq!(
            base_option_name("-print_graphs_file:0"),
            "-print_graphs_file"
        );
        assert_eq!(base_option_name("-sdp_file:0"), "-sdp_file");
        assert_eq!(base_option_name("-vf:0"), "-vf");
        assert_eq!(base_option_name("-filter_complex:0"), "-filter_complex");
        assert_eq!(base_option_name("-lavfi:0"), "-lavfi");
        assert_eq!(
            base_option_name("-filter_complex_script:0"),
            "-filter_complex_script"
        );
        assert_eq!(base_option_name("-report:0"), "-report");
        assert_eq!(base_option_name("-vstats:0"), "-vstats");
        assert_eq!(base_option_name("-/filter_complex"), "-/filter_complex");
        assert_eq!(base_option_name("-/filter_complex:0"), "-/filter_complex");
        assert!(is_file_backed_option_flag("-/filter_complex"));
        assert!(is_file_backed_option_flag("-/filter_complex:0"));
        assert!(!is_file_backed_option_flag("-filter_complex"));
        assert!(!is_any_filter_flag("-/filter_complex:0"));
        assert!(is_file_input_option_flag("-/filter_complex:0"));
        assert!(is_url_option_flag("-/filter_complex:0"));
        assert_eq!(
            base_option_name("-protocol_whitelist=file,pipe"),
            "-protocol_whitelist=file,pipe"
        );
        assert_eq!(base_option_name("--help"), "--help");
        assert_eq!(base_option_name("-"), "-");

        // KNOWN_VALUE_TAKING_OPTIONS must be strictly disjoint from all value-less option tables.
        for &known in KNOWN_VALUE_TAKING_OPTIONS {
            assert!(
                !is_valueless_ffmpeg_option(known),
                "known value-taking option '{known}' must not be classified as value-less"
            );
            assert!(
                option_takes_value(known),
                "known value-taking option '{known}' must take a value"
            );
            assert!(
                is_known_value_taking_option(known),
                "known value-taking option '{known}' must match is_known_value_taking_option"
            );
        }
        for &b in FFTOOLS_BOOL_OPTIONS {
            let flag = format!("-{b}");
            let neg = format!("-no{b}");
            assert!(!is_known_value_taking_option(&flag));
            assert!(!is_known_value_taking_option(&neg));
        }
        for &f in FFTOOLS_VALUELESS_FUNC_OPTIONS {
            let flag = format!("-{f}");
            assert!(!is_known_value_taking_option(&flag));
        }
    }

    #[test]
    fn rereview_r2_finding_1_stream_specifier_forms_caught() {
        let jf_roots = ["/var/cache/jellyfin"];

        // 1. Output confinement & cwd-clamp bypasses via `:0` stream specifiers.
        for (label, args, expected_path) in [
            (
                "-progress:0 outside root",
                vec![
                    "-i",
                    "/media/Movies/x.mkv",
                    "-progress:0",
                    "/tmp/evil.txt",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/tmp/evil.txt",
            ),
            (
                "-vstats_file:0 outside root",
                vec![
                    "-i",
                    "/media/Movies/x.mkv",
                    "-vstats_file:0",
                    "/tmp/evil_vstats.log",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/tmp/evil_vstats.log",
            ),
            (
                "-print_graphs_file:0 outside root",
                vec![
                    "-i",
                    "/media/Movies/x.mkv",
                    "-print_graphs_file:0",
                    "/tmp/evil_graphs.json",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/tmp/evil_graphs.json",
            ),
            (
                "-sdp_file:0 outside root",
                vec![
                    "-i",
                    "/media/Movies/x.mkv",
                    "-sdp_file:0",
                    "/tmp/evil.sdp",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/tmp/evil.sdp",
            ),
            (
                "-f:0 tee slave outside root",
                vec![
                    "-i",
                    "/media/Movies/x.mkv",
                    "-map",
                    "0:v",
                    "-c:v",
                    "libx264",
                    "-f:0",
                    "tee",
                    "-y",
                    "/var/cache/jellyfin/transcodes/ok.ts|/tmp/evil.ts",
                ],
                "/tmp/evil.ts",
            ),
        ] {
            assert_eq!(
                first_output_path_outside_roots(&args, "/", &jf_roots).as_deref(),
                Some(expected_path),
                "case '{label}' must fail output confinement"
            );
            assert!(
                extract_all_referenced_paths(&args).contains(&expected_path.to_string()),
                "case '{label}' must include '{expected_path}' in referenced paths"
            );
            assert!(
                dispatcher_force_local_reason(&args, "/", &jf_roots).is_some(),
                "case '{label}' must force local"
            );
        }

        // Relative `-progress:0`, `-report:0`, `-vstats:0` must trip both output confinement and worker cwd-clamp.
        for (label, args) in [
            (
                "-progress:0 relative",
                vec![
                    "-i",
                    "/media/Movies/x.mkv",
                    "-progress:0",
                    "relative_evil.log",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
            ),
            (
                "-report:0",
                vec![
                    "-report:0",
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
            ),
            (
                "-vstats:0",
                vec![
                    "-vstats:0",
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
            ),
        ] {
            assert!(
                first_output_path_outside_roots(&args, "/", &jf_roots).is_some(),
                "case '{label}' must be caught by output confinement"
            );
            assert!(
                first_cwd_relative_output_path(&args).is_some(),
                "case '{label}' must be caught by worker cwd-clamp"
            );
        }

        // 2. Worker SSRF bypasses via `:0` stream specifiers (including 2-level escaped movie URLs).
        for (label, args) in [
            (
                "-progress:0 http SSRF",
                vec![
                    "-i",
                    "/media/Movies/x.mkv",
                    "-progress:0",
                    "http://169.254.169.254/exfil",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
            ),
            (
                "-f:0 tee http SSRF",
                vec![
                    "-i",
                    "/media/Movies/x.mkv",
                    "-map",
                    "0:v",
                    "-c:v",
                    "libx264",
                    "-f:0",
                    "tee",
                    "-y",
                    "/var/cache/jellyfin/transcodes/ok.ts|[f=mpegts]http://169.254.169.254/exfil",
                ],
            ),
            (
                "-filter_complex:0 movie double-escaped SSRF",
                vec![
                    "-i",
                    "/media/Movies/x.mkv",
                    "-filter_complex:0",
                    r"movie=filename=http\\://169.254.169.254\\:80/ssrf.mp4[v]",
                    "-map",
                    "[v]",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
            ),
            (
                "-f:0 lavfi -i movie double-escaped SSRF",
                vec![
                    "-f:0",
                    "lavfi",
                    "-i",
                    r"movie=http\\://169.254.169.254\\:80/ssrf.mp4",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
            ),
            (
                "-vf:0 movie SSRF",
                vec![
                    "-i",
                    "/media/Movies/x.mkv",
                    "-vf:0",
                    r"movie=http\://169.254.169.254/ssrf.mp4",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
            ),
            (
                "-lavfi:0 movie SSRF",
                vec![
                    "-i",
                    "/media/Movies/x.mkv",
                    "-lavfi:0",
                    r"movie=http\://169.254.169.254/ssrf.mp4",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
            ),
            (
                "-filter_complex_script:0 http SSRF",
                vec![
                    "-i",
                    "/media/Movies/x.mkv",
                    "-filter_complex_script:0",
                    "http://169.254.169.254/script.txt",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
            ),
            (
                "-i:0 http SSRF",
                vec![
                    "-i:0",
                    "http://169.254.169.254/in.mkv",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
            ),
            (
                "-protocol_whitelist:0 widening",
                vec![
                    "-protocol_whitelist:0",
                    "file,http",
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
            ),
        ] {
            assert!(
                has_network_input(&args),
                "case '{label}' must trigger has_network_input"
            );
            assert!(
                validate_worker_args(&args).is_err(),
                "case '{label}' must be rejected by validate_worker_args"
            );
        }

        // 3. Thread-cap & render-node rewriter respect `:0` normalized option names.
        let capped = apply_ffmpeg_thread_cap(
            &[
                "-i:0",
                "/media/Movies/x.mkv",
                "-filter_complex:0",
                "[0:v]scale=1280:720[v]",
                "-map",
                "[v]",
                "-c:v",
                "libx264",
                "/var/cache/jellyfin/transcodes/out.mp4",
            ],
            4,
        );
        assert!(capped
            .windows(2)
            .any(|w| w == ["-filter_complex_threads", "4"]));
        let rewritten = rewrite_any_render_node(
            &[
                "-vaapi_device:0",
                "/dev/dri/renderD128",
                "-i",
                "/media/Movies/x.mkv",
                "/var/cache/jellyfin/transcodes/out.mp4",
            ],
            "/dev/dri/renderD129",
        );
        assert_eq!(rewritten[1], "/dev/dri/renderD129");
    }

    #[test]
    fn rereview_r2_finding_2_file_output_avoptions_caught() {
        let jf_roots = ["/var/cache/jellyfin"];
        let cases: &[(&str, &[&str], &str)] = &[
            (
                "-segment_header_filename outside root",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "-f",
                    "segment",
                    "-segment_header_filename",
                    "/tmp/evil_hdr.bin",
                    "/var/cache/jellyfin/transcodes/seg%d.mkv",
                ],
                "/tmp/evil_hdr.bin",
            ),
            (
                "-hls_master_name traversal to silo (cwd=/)",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "-f",
                    "dash",
                    "-hls_playlist",
                    "1",
                    "-hls_master_name",
                    "../../silo/pwn.m3u8",
                    "/var/cache/jellyfin/transcodes/manifest.mpd",
                ],
                "/var/cache/silo/pwn.m3u8",
            ),
            (
                "-single_file_name traversal to silo (cwd=/)",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "-f",
                    "dash",
                    "-single_file",
                    "1",
                    "-single_file_name",
                    "../../silo/pwn.m4s",
                    "/var/cache/jellyfin/transcodes/manifest.mpd",
                ],
                "/var/cache/silo/pwn.m4s",
            ),
            (
                "-header outside root",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-map",
                    "0:v",
                    "-c:v",
                    "libvpx",
                    "-f",
                    "webm_chunk",
                    "-header",
                    "/tmp/evil_webm.hdr",
                    "/var/cache/jellyfin/transcodes/chunk_%d.chk",
                ],
                "/tmp/evil_webm.hdr",
            ),
            (
                "-x265-stats outside root",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx265",
                    "-x265-params",
                    "pass=1",
                    "-x265-stats",
                    "/tmp/evil_x265.log",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/tmp/evil_x265.log",
            ),
        ];

        for (label, args, expected_ref) in cases {
            assert!(
                first_output_path_outside_roots(args, "/", &jf_roots).is_some(),
                "case '{label}' must fail output confinement"
            );
            assert!(
                dispatcher_force_local_reason(args, "/", &jf_roots).is_some(),
                "case '{label}' must force local"
            );
            assert!(
                extract_referenced_paths(args, "/").contains(&expected_ref.to_string()),
                "case '{label}' must include '{expected_ref}' in referenced paths"
            );
        }

        // DASH relative traversal options must also fail worker cwd-clamp.
        assert!(first_cwd_relative_output_path(cases[1].1).is_some());
        assert!(first_cwd_relative_output_path(cases[2].1).is_some());
    }

    #[test]
    fn rereview_r2_finding_3_trailing_global_options_and_unknown_final_guard() {
        let jf_roots = ["/var/cache/jellyfin"];

        // 1. Thread cap must NOT corrupt trailing `-loglevel error` when `-c:v` is absent.
        let trailing_no_vcodec = [
            "-i",
            "/media/Movies/x.mkv",
            "/var/cache/jellyfin/transcodes/out.mp4",
            "-loglevel",
            "error",
        ];
        assert_eq!(
            apply_ffmpeg_thread_cap(&trailing_no_vcodec, 4),
            vec_s(&[
                "-threads",
                "4",
                "-i",
                "/media/Movies/x.mkv",
                "-threads",
                "4",
                "/var/cache/jellyfin/transcodes/out.mp4",
                "-loglevel",
                "error",
            ])
        );
        assert_eq!(
            extract_output_paths(&trailing_no_vcodec),
            vec!["/var/cache/jellyfin/transcodes/out.mp4".to_string()]
        );

        // 2. Output extraction, confinement, cwd-clamp, and dispatcher must treat out.mp4 as the only output.
        let trailing_with_vcodec = [
            "-i",
            "/media/Movies/x.mkv",
            "-c:v",
            "libx264",
            "/var/cache/jellyfin/transcodes/out.mp4",
            "-loglevel",
            "error",
        ];
        assert_eq!(
            extract_output_paths(&trailing_with_vcodec),
            vec!["/var/cache/jellyfin/transcodes/out.mp4".to_string()]
        );
        assert_eq!(
            first_output_path_outside_roots(&trailing_with_vcodec, "/", &jf_roots),
            None
        );
        assert_eq!(first_cwd_relative_output_path(&trailing_with_vcodec), None);
        assert_eq!(
            dispatcher_force_local_reason(&trailing_with_vcodec, "/", &jf_roots),
            None
        );

        // 3. Lavfi null probe with trailing `-loglevel error` must still be classified as a probe.
        let lavfi_null_trailing = [
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=16x16:d=0.04",
            "-f",
            "null",
            "-",
            "-loglevel",
            "error",
        ];
        assert!(is_probe(&lavfi_null_trailing));

        // 4. Unknown flag before final output + trailing value-less `-y` still fails closed.
        let unknown_before_out_and_y = [
            "-i",
            "/media/Movies/x.mkv",
            "-c:v",
            "libx264",
            "-unrecognized_future_bool",
            "/tmp/outside.mp4",
            "-y",
        ];
        assert_eq!(
            first_output_path_outside_roots(&unknown_before_out_and_y, "/", &jf_roots).as_deref(),
            Some("/tmp/outside.mp4")
        );
        assert!(dispatcher_force_local_reason(&unknown_before_out_and_y, "/", &jf_roots).is_some());
    }

    #[test]
    fn generic_deny_zone_scanner_enforces_system_worker_and_cross_app_isolation() {
        let (jf_deny, jf_allow) =
            deny_zones_for_app(af_models::transcode_apps::TranscodeAppId::Jellyfin);
        let (silo_deny, silo_allow) =
            deny_zones_for_app(af_models::transcode_apps::TranscodeAppId::Silo);
        let empty_env: &[(&str, &str)] = &[];

        // Unknown AVOptions, filter sub-values, key=value, traversal, worker runtime/cache, /etc, etc.
        type DenyCase<'a> = (&'a str, &'a [&'a str], &'a str, &'a [(&'a str, &'a str)]);
        let jf_denied_cases: &[DenyCase<'_>] = &[
            (
                "unknown AVOption writing to /etc",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "-unknown_future_opt",
                    "/etc/cron.d/pwn",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/",
                empty_env,
            ),
            (
                "unknown AVOption targeting worker runtime dir",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "-unknown_future_opt",
                    "/run/aetherflow-transcode-worker/pwn",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/",
                empty_env,
            ),
            (
                "unknown AVOption targeting worker cache dir",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "-unknown_future_opt",
                    "/var/cache/aetherflow-transcode-worker/pwn",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/",
                empty_env,
            ),
            (
                "system deny zones (/root, /home, /proc, /sys, /boot, /run, /var/lib/aetherflow)",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-unknown_opt",
                    "k=/home/alice/.ssh/id_rsa",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/",
                empty_env,
            ),
            (
                "other /var/lib dir (/var/lib/aetherflow)",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-unknown_opt",
                    "/var/lib/aetherflow/aetherflow.db",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/",
                empty_env,
            ),
            (
                "cross-app via filter sub-value subtitles=f=/var/cache/silo/...",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-vf",
                    "scale=1280:720,subtitles=f=/var/cache/silo/transcode/sub.ass:si=0",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/",
                empty_env,
            ),
            (
                "cross-app via single-quoted filter sub-value",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-vf",
                    "subtitles=f='/var/cache/silo/transcode/sub.ass'",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/",
                empty_env,
            ),
            (
                "cross-app via relative ../ against cwd",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-unknown_opt",
                    "../../silo/transcode/secret.ts",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/var/cache/jellyfin/transcodes",
                empty_env,
            ),
            (
                "cross-app via -hls_master_name ../../silo/x with cwd=/",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "-f",
                    "dash",
                    "-hls_master_name",
                    "../../silo/x.m3u8",
                    "/var/cache/jellyfin/transcodes/manifest.mpd",
                ],
                "/",
                empty_env,
            ),
            (
                "cross-app via unknown option ../../silo/x with cwd=/ and output in jellyfin dir",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "-future_dash_opt",
                    "../../silo/x.m3u8",
                    "/var/cache/jellyfin/transcodes/manifest.mpd",
                ],
                "/",
                empty_env,
            ),
            (
                "cross-app via key=value inside colon-delimited option value",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx265",
                    "-x265-params",
                    "pass=1:stats=/etc/pwn.log",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/",
                empty_env,
            ),
            (
                "pipe-delimited sub-value targeting /proc",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-unknown_opt",
                    "a=1|b=/proc/self/environ",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/",
                empty_env,
            ),
            (
                "file:-prefixed path targeting /sys",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-unknown_opt",
                    "file:///sys/kernel/notes",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/",
                empty_env,
            ),
            (
                "cwd inside /etc",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/etc",
                empty_env,
            ),
            (
                "cwd inside /var/lib/silo for jellyfin job",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/var/lib/silo",
                empty_env,
            ),
            (
                "env value targeting /var/cache/silo",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/",
                &[("TMPDIR", "/var/cache/silo/af-tmp")],
            ),
            (
                "env colon-list targeting /etc outside /etc/fonts",
                &[
                    "-i",
                    "/media/Movies/x.mkv",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.mp4",
                ],
                "/",
                &[("FONTCONFIG_PATH", "/usr/share/fonts:/etc/shadow")],
            ),
        ];

        for (label, args, cwd, env_subset) in jf_denied_cases {
            assert!(
                first_deny_zone_violation(args, cwd, env_subset, &jf_deny, &jf_allow).is_some(),
                "expected deny-zone violation for case '{label}'"
            );
        }

        // Remaining system deny zones (/root, /boot, /run) via validate_worker_request.
        for bad_path in [
            "/root/.bashrc",
            "/boot/vmlinuz",
            "/run/aetherflow/runner.sock",
            "/run/aetherflow-transcode-worker/worker.sock",
            "/var/cache/aetherflow-transcode-worker/x",
            "/etc/passwd",
            "/home/user/.ssh/id_rsa",
            "/proc/self/cmdline",
            "/sys/class/drm/card0",
            "/var/lib/dpkg/status",
        ] {
            let args = [
                "-i",
                "/media/Movies/x.mkv",
                "-unknown_opt",
                bad_path,
                "/var/cache/jellyfin/transcodes/out.mp4",
            ];
            assert!(
                validate_worker_request(&args, "/", empty_env).is_err(),
                "worker must reject deny-zone path '{bad_path}'"
            );
        }

        // Media libraries under /home/<user>/ stay offloadable (worker runs ProtectHome=read-only);
        // only hidden entries below a home directory are denied.
        let home_media = [
            "-i",
            "file:/home/alice/Media/Movies/x.mkv",
            "-vf",
            "subtitles=f='/home/alice/Media/Movies/x.srt'",
            "-c:v",
            "libx264",
            "/var/cache/jellyfin/transcodes/out.m3u8",
        ];
        assert_eq!(
            first_deny_zone_violation(&home_media, "/", empty_env, &jf_deny, &jf_allow),
            None,
            "visible /home media paths must not be denied"
        );
        assert!(validate_worker_request(&home_media, "/", empty_env).is_ok());
        for hidden in [
            "/home/alice/.ssh/id_rsa",
            "/home/alice/.config/silo/x",
            "/home/alice/Media/.secret/x.mkv",
        ] {
            let args = ["-i", hidden, "/var/cache/jellyfin/transcodes/out.mp4"];
            assert!(
                first_deny_zone_violation(&args, "/", empty_env, &jf_deny, &jf_allow).is_some(),
                "hidden home path '{hidden}' must be denied"
            );
        }

        // Relative parent traversal is rejected outright: the worker may run the child from a
        // clamped cwd at a different depth than the controller's cwd, so `..` targets cannot be
        // decided lexically (rereview-r4 F1).
        for (args, cwd) in [
            (
                vec![
                    "-i",
                    "../../../var/cache/silo/transcode/x.ts",
                    "/var/cache/jellyfin/transcodes/o.ts",
                ],
                "/var/cache/jellyfin/transcodes/a/b",
            ),
            (
                vec![
                    "-i",
                    "/media/x.mkv",
                    "-x264opts",
                    "dump-yuv=../../x.yuv",
                    "/var/cache/jellyfin/transcodes/o.ts",
                ],
                "/var/cache/jellyfin/transcodes",
            ),
            (
                vec![
                    "-i",
                    "/media/x.mkv",
                    "-vf",
                    "psnr=stats_file=../sibling/s.log",
                    "/var/cache/jellyfin/transcodes/o.ts",
                ],
                "/var/cache/jellyfin/transcodes/session",
            ),
        ] {
            assert!(
                first_deny_zone_violation(&args, cwd, empty_env, &jf_deny, &jf_allow).is_some(),
                "relative parent traversal must be denied on the controller: {args:?}"
            );
            assert!(
                validate_worker_request(&args, cwd, empty_env).is_err(),
                "relative parent traversal must be rejected by the worker: {args:?}"
            );
        }

        // Legitimate paths remain allowed: /usr/share/fonts, /dev/dri/*, media, own state dir, own cache dir.
        let legit_jf = [
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128,driver=iHD",
            "-i",
            "file:/media/Movies/4k.mkv",
            "-vf",
            "subtitles=f='/var/lib/jellyfin/data/subtitles/sub.ass':fontsdir='/usr/share/fonts/truetype/dejavu'",
            "-c:v",
            "h264_vaapi",
            "/var/cache/jellyfin/transcodes/out.m3u8",
        ];
        assert_eq!(
            first_deny_zone_violation(
                &legit_jf,
                "/var/lib/jellyfin",
                &[("TMPDIR", "/var/cache/jellyfin/af-tmp")],
                &jf_deny,
                &jf_allow,
            ),
            None
        );
        assert!(validate_worker_request(
            &legit_jf,
            "/var/lib/jellyfin",
            &[("TMPDIR", "/var/cache/jellyfin/af-tmp")],
        )
        .is_ok());

        // Silo job using its own /var/lib/silo cwd + /var/cache/silo cache is allowed, while
        // referencing /var/lib/jellyfin is denied for Silo.
        let legit_silo = [
            "-i",
            "/srv/media/movie.mkv",
            "-c:v",
            "libx264",
            "/var/cache/silo/transcode/sess1/stream.m3u8",
        ];
        assert_eq!(
            first_deny_zone_violation(
                &legit_silo,
                "/var/lib/silo",
                &[("TMPDIR", "/var/cache/silo/af-tmp")],
                &silo_deny,
                &silo_allow,
            ),
            None
        );
        let silo_reading_jf_state = [
            "-i",
            "/srv/media/movie.mkv",
            "-vf",
            "subtitles=/var/lib/jellyfin/data/subtitles/sub.ass",
            "-c:v",
            "libx264",
            "/var/cache/silo/transcode/sess1/stream.m3u8",
        ];
        assert!(first_deny_zone_violation(
            &silo_reading_jf_state,
            "/var/lib/silo",
            empty_env,
            &silo_deny,
            &silo_allow,
        )
        .is_some());
    }

    #[test]
    fn rereview_r3_f1_network_vectors_force_local_and_fail_worker_validation() {
        let vectors: &[(&str, &[&str])] = &[
            (
                "-f fifo -fifo_format tee with network slave",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-map",
                    "0:v",
                    "-c:v",
                    "libx264",
                    "-f",
                    "fifo",
                    "-fifo_format",
                    "tee",
                    "/var/cache/jellyfin/transcodes/ok.ts|[f=mpegts]http://169.254.169.254/exfil",
                ],
            ),
            (
                "-f fifo -format_opts with network hls_segment_filename",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-map",
                    "0:v",
                    "-c:v",
                    "libx264",
                    "-f",
                    "fifo",
                    "-fifo_format",
                    "hls",
                    "-format_opts",
                    "hls_segment_filename=http\\://169.254.169.254/seg_%d.ts",
                    "/var/cache/jellyfin/transcodes/ok.m3u8",
                ],
            ),
            (
                "-vf metadata file= with double-escaped http URL",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx264",
                    "-vf",
                    r"metadata=mode=print:file=http\\://169.254.169.254\\:80/exfil",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
            (
                "-af ametadata file= with single-escaped https URL",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx264",
                    "-af",
                    r"ametadata=mode=print:file=https\://169.254.169.254/exfil",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
            (
                "-f lavfi -graph movie= with double-escaped http URL",
                &[
                    "-f",
                    "lavfi",
                    "-graph",
                    r"movie=http\\://169.254.169.254\\:80/a.mp4",
                    "-i",
                    "dummy",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
            (
                "-f lavfi -graph amovie= with http URL",
                &[
                    "-f",
                    "lavfi",
                    "-graph",
                    r"amovie=filename=http\://169.254.169.254/a.mp3",
                    "-i",
                    "dummy",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
            (
                "-f lavfi -graph_file with http URL",
                &[
                    "-f",
                    "lavfi",
                    "-graph_file",
                    "http://169.254.169.254/graph.txt",
                    "-i",
                    "dummy",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
            (
                "tee: protocol with local first slave and http second slave",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx264",
                    "-f",
                    "mpegts",
                    "tee:/var/cache/jellyfin/transcodes/ok.ts|http://169.254.169.254/exfil",
                ],
            ),
        ];

        let empty_env: &[(&str, &str)] = &[];
        for (label, args) in vectors {
            assert!(
                has_network_input(args),
                "has_network_input must return true for '{label}'"
            );
            assert!(
                validate_worker_request(args, "/", empty_env).is_err(),
                "validate_worker_request must reject '{label}'"
            );
        }

        // Benign local filter with `file=` and local `-graph` movie stays non-network.
        let local_graph = [
            "-f",
            "lavfi",
            "-graph",
            "movie=/mnt/media/logo.png",
            "-i",
            "dummy",
            "-c:v",
            "libx264",
            "/var/cache/jellyfin/transcodes/ok.mp4",
        ];
        assert!(!has_network_input(&local_graph));
    }

    #[test]
    fn rereview_r3_f2_file_writing_vectors_detected_for_outside_roots_and_clamped_cwd() {
        let jf_roots = [
            "/var/cache/jellyfin/transcodes",
            "/var/cache/jellyfin/af-tmp",
        ];

        // 1. Absolute outside-root variants -> caught by first_output_path_outside_roots and dispatcher_force_local_reason.
        let outside_cases: &[(&str, &[&str])] = &[
            (
                "-hls_subtitle_path outside roots",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx264",
                    "-c:s",
                    "webvtt",
                    "-f",
                    "hls",
                    "-hls_subtitle_path",
                    "/tmp/pwn.m3u8",
                    "-hls_segment_filename",
                    "/var/cache/jellyfin/transcodes/s%d.ts",
                    "/var/cache/jellyfin/transcodes/out.m3u8",
                ],
            ),
            (
                "-f fifo -fifo_format tee outside slave",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-map",
                    "0:v",
                    "-c:v",
                    "libx264",
                    "-f",
                    "fifo",
                    "-fifo_format",
                    "tee",
                    "/var/cache/jellyfin/transcodes/ok.ts|[f=mpegts]/tmp/pwn.ts",
                ],
            ),
            (
                "-f fifo -format_opts hls_segment_filename outside roots",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-map",
                    "0:v",
                    "-c:v",
                    "libx264",
                    "-f",
                    "fifo",
                    "-fifo_format",
                    "hls",
                    "-format_opts",
                    "hls_segment_filename=/tmp/pwn_%d.ts",
                    "/var/cache/jellyfin/transcodes/ok.m3u8",
                ],
            ),
            (
                "-vf metadata file= outside roots",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx264",
                    "-vf",
                    "metadata=mode=print:file=/tmp/pwn.txt",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
            (
                "-af ametadata file= outside roots",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx264",
                    "-af",
                    "ametadata=mode=print:file=/tmp/pwn_a.txt",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
            (
                "-vf signature filename= outside roots",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx264",
                    "-vf",
                    "signature=filename=/tmp/pwn.sig",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
            (
                "-vf psnr stats_file= outside roots",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx264",
                    "-vf",
                    "psnr=stats_file=/tmp/pwn.psnr",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
            (
                "-vf ssim stats_file= outside roots",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx264",
                    "-vf",
                    "ssim=stats_file=/tmp/pwn.ssim",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
            (
                "generic future filter file= outside roots",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx264",
                    "-vf",
                    "futurefilter=mode=1:file=/tmp/pwn.log",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
            (
                "-x265-params stats= outside roots",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx265",
                    "-x265-params",
                    "pass=1:stats=/tmp/pwn.log",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
            (
                "-x265-params csv= outside roots",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx265",
                    "-x265-params",
                    "csv=/tmp/pwn.csv",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
            (
                "-x265-params analysis-save= outside roots",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx265",
                    "-x265-params",
                    "analysis-save=/tmp/pwn.dat",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
            (
                "-x265-params analysis-load= outside roots",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx265",
                    "-x265-params",
                    "analysis-load=/tmp/pwn.dat",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
            (
                "-x264-params stats= outside roots",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx264",
                    "-x264-params",
                    "pass=1:stats=/tmp/pwn264.log",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
        ];

        for (label, args) in outside_cases {
            assert!(
                first_output_path_outside_roots(args, "/var/lib/jellyfin", &jf_roots).is_some(),
                "first_output_path_outside_roots must catch '{label}'"
            );
            assert!(
                dispatcher_force_local_reason_for_app(
                    Some(af_models::transcode_apps::TranscodeAppId::Jellyfin),
                    args,
                    "/var/lib/jellyfin",
                    &jf_roots,
                )
                .is_some(),
                "dispatcher_force_local_reason_for_app must force local for '{label}'"
            );
        }

        // 2. Relative variants -> caught by first_cwd_relative_output_path when worker clamps cwd.
        let relative_cases: &[(&str, &[&str])] = &[
            (
                "relative -hls_subtitle_path",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx264",
                    "-f",
                    "hls",
                    "-hls_subtitle_path",
                    "pwn.m3u8",
                    "/var/cache/jellyfin/transcodes/out.m3u8",
                ],
            ),
            (
                "relative -f fifo -fifo_format tee slave",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx264",
                    "-f",
                    "fifo",
                    "-fifo_format",
                    "tee",
                    "/var/cache/jellyfin/transcodes/ok.ts|[f=mpegts]pwn.ts",
                ],
            ),
            (
                "relative -f fifo -format_opts",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx264",
                    "-f",
                    "fifo",
                    "-fifo_format",
                    "hls",
                    "-format_opts",
                    "hls_segment_filename=pwn_%d.ts",
                    "/var/cache/jellyfin/transcodes/ok.m3u8",
                ],
            ),
            (
                "relative -vf metadata file=",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx264",
                    "-vf",
                    "metadata=mode=print:file=pwn.txt",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
            (
                "relative -vf signature filename=",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx264",
                    "-vf",
                    "signature=filename=pwn.sig",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
            (
                "relative -vf psnr stats_file=",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx264",
                    "-vf",
                    "psnr=stats_file=pwn.psnr",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
            (
                "relative -x265-params stats=",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx265",
                    "-x265-params",
                    "pass=1:stats=pwn.log",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
            (
                "relative -x264-params stats=",
                &[
                    "-i",
                    "/mnt/media/x.mkv",
                    "-c:v",
                    "libx264",
                    "-x264-params",
                    "pass=1:stats=pwn264.log",
                    "/var/cache/jellyfin/transcodes/ok.mp4",
                ],
            ),
        ];

        for (label, args) in relative_cases {
            assert!(
                first_cwd_relative_output_path(args).is_some(),
                "first_cwd_relative_output_path must catch '{label}'"
            );
        }

        // 3. Read-only filters (`subtitles=filename=...`, `lut3d=file=...`) MUST NOT be flagged as outputs.
        let readonly_subtitles = [
            "-i",
            "/mnt/media/x.mkv",
            "-vf",
            "subtitles=filename='/mnt/media/sub.srt',lut3d=file='/mnt/media/tone.cube'",
            "-c:v",
            "libx264",
            "/var/cache/jellyfin/transcodes/ok.m3u8",
        ];
        assert_eq!(
            first_output_path_outside_roots(&readonly_subtitles, "/", &jf_roots),
            None,
            "read-only subtitles/lut3d filters must not be classified as output paths"
        );
        assert_eq!(first_cwd_relative_output_path(&readonly_subtitles), None);
    }

    #[test]
    fn rereview_r3_f4_f5_f6_home_top_hidden_custom_roots_and_etc_fonts() {
        use af_models::transcode_apps::TranscodeAppId;

        let empty_env: &[(&str, &str)] = &[];
        let (jf_deny, jf_allow) = deny_zones_for_app(TranscodeAppId::Jellyfin);

        // F4: Hidden entries directly under /home must be denied.
        for hidden in [
            "/home/.ecryptfs/alice/.Private/secret",
            "/home/.snapshots/1/snapshot/etc/shadow",
            "/home/.secret/id_rsa",
            "/home/.hidden",
        ] {
            let args = [
                "-i",
                hidden,
                "-c:v",
                "libx264",
                "/var/cache/jellyfin/transcodes/out.mp4",
            ];
            assert!(
                first_deny_zone_violation(&args, "/", empty_env, &jf_deny, &jf_allow).is_some(),
                "top-level hidden /home path '{hidden}' must be denied"
            );
            assert!(
                validate_worker_request(&args, "/", empty_env).is_err(),
                "worker validation must deny top-level hidden /home path '{hidden}'"
            );
        }
        // Visible /home/<user>/... stays allowed.
        let visible_home = [
            "-i",
            "/home/alice/Media/movie.mkv",
            "-c:v",
            "libx264",
            "/var/cache/jellyfin/transcodes/out.mp4",
        ];
        assert_eq!(
            first_deny_zone_violation(&visible_home, "/", empty_env, &jf_deny, &jf_allow),
            None
        );

        // F5: Custom-root Jellyfin and Silo jobs attributed via source_app may reference their own
        // /var/lib/<app> state dir (and cwd) without being forced local, while cross-app state
        // dirs remain denied.
        let custom_jf_roots = ["/mnt/nvme/jf-transcodes", "/mnt/nvme/jf-tmp"];
        let custom_jf_args = [
            "-i",
            "/mnt/media/movie.mkv",
            "-vf",
            "subtitles=f='/var/lib/jellyfin/data/subtitles/sub.ass'",
            "-c:v",
            "libx264",
            "/mnt/nvme/jf-transcodes/stream.m3u8",
        ];
        assert_eq!(
            dispatcher_force_local_reason_for_app(
                Some(TranscodeAppId::Jellyfin),
                &custom_jf_args,
                "/var/lib/jellyfin",
                &custom_jf_roots,
            ),
            None,
            "custom-root Jellyfin job with own /var/lib/jellyfin cwd & subtitle must not be forced local"
        );
        // Custom-root Jellyfin referencing Silo's /var/lib/silo is still forced local.
        let custom_jf_cross = [
            "-i",
            "/mnt/media/movie.mkv",
            "-vf",
            "subtitles=f='/var/lib/silo/sub.ass'",
            "-c:v",
            "libx264",
            "/mnt/nvme/jf-transcodes/stream.m3u8",
        ];
        assert!(dispatcher_force_local_reason_for_app(
            Some(TranscodeAppId::Jellyfin),
            &custom_jf_cross,
            "/var/lib/jellyfin",
            &custom_jf_roots,
        )
        .is_some());

        let custom_silo_roots = ["/mnt/nvme/silo-transcode", "/mnt/nvme/silo-tmp"];
        let custom_silo_args = [
            "-i",
            "/mnt/media/movie.mkv",
            "-c:v",
            "libx264",
            "/mnt/nvme/silo-transcode/s1/stream.m3u8",
        ];
        assert_eq!(
            dispatcher_force_local_reason_for_app(
                Some(TranscodeAppId::Silo),
                &custom_silo_args,
                "/var/lib/silo",
                &custom_silo_roots,
            ),
            None,
            "custom-root Silo job with own /var/lib/silo cwd must not be forced local"
        );
        assert!(dispatcher_force_local_reason_for_app(
            Some(TranscodeAppId::Silo),
            &custom_silo_args,
            "/var/lib/jellyfin",
            &custom_silo_roots,
        )
        .is_some());

        // F6: Read-only /etc/fonts (forwarded via FONTCONFIG_FILE / FONTCONFIG_PATH) is allowed,
        // while /etc/passwd, /etc/fonts/../passwd, /etc/fonts2, /etc/aetherflow, etc. are denied.
        let fontconfig_env = [
            ("FONTCONFIG_FILE", "/etc/fonts/fonts.conf"),
            ("FONTCONFIG_PATH", "/etc/fonts:/var/cache/jellyfin/fonts"),
        ];
        let basic_jf = [
            "-i",
            "/mnt/media/movie.mkv",
            "-c:v",
            "libx264",
            "/var/cache/jellyfin/transcodes/out.mp4",
        ];
        assert_eq!(
            first_deny_zone_violation(
                &basic_jf,
                "/var/lib/jellyfin",
                &fontconfig_env,
                &jf_deny,
                &jf_allow
            ),
            None,
            "FONTCONFIG_FILE=/etc/fonts/fonts.conf and FONTCONFIG_PATH=/etc/fonts must pass"
        );
        assert!(
            validate_worker_request(&basic_jf, "/var/lib/jellyfin", &fontconfig_env).is_ok(),
            "worker validation must accept forwarded /etc/fonts fontconfig env"
        );

        for denied_etc in [
            "/etc/passwd",
            "/etc/shadow",
            "/etc/fonts/../passwd",
            "/etc/fonts2/fonts.conf",
            "/etc/aetherflow/aetherflow.env",
            "/etc/silo/silo.env",
        ] {
            assert!(
                first_deny_zone_violation(
                    &basic_jf,
                    "/",
                    &[("FONTCONFIG_FILE", denied_etc)],
                    &jf_deny,
                    &jf_allow,
                )
                .is_some(),
                "non-/etc/fonts path '{denied_etc}' must stay denied"
            );
            assert!(
                validate_worker_request(&basic_jf, "/", &[("FONTCONFIG_FILE", denied_etc)])
                    .is_err(),
                "worker validation must deny '{denied_etc}'"
            );
        }
    }

    /// Jellyfin 12.4's AMD VA-API job with hardware decoding disabled: software decode and scale,
    /// then `hwupload_vaapi` feeds `h264_vaapi`.
    fn jellyfin_amd_software_decode_job() -> Vec<String> {
        vec_s(&[
            "-analyzeduration",
            "200M",
            "-probesize",
            "1G",
            "-f",
            "matroska",
            "-init_hw_device",
            "drm=dr:/dev/dri/renderD128",
            "-init_hw_device",
            "vaapi=va@dr",
            "-init_hw_device",
            "vulkan=vk@dr",
            "-filter_hw_device",
            "vk",
            "-noautorotate",
            "-i",
            "file:/srv/media/movie.mkv",
            "-noautoscale",
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
            "-threads",
            "0",
            "-map",
            "0:0",
            "-map",
            "0:1",
            "-map",
            "-0:s",
            "-codec:v:0",
            "h264_vaapi",
            "-rc_mode",
            "VBR",
            "-b:v",
            "10765480",
            "-maxrate",
            "10765480",
            "-bufsize",
            "21530960",
            "-profile:v:0",
            "high",
            "-force_key_frames:0",
            "expr:gte(t,n_forced*3)",
            "-vf",
            r"setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709,scale=trunc(min(max(iw\,ih*a)\,min(1920\,1080*a))/2)*2:trunc(min(max(iw/a\,ih)\,min(1920/a\,1080))/2)*2,format=nv12,hwupload_vaapi",
            "-codec:a:0",
            "copy",
            "-f",
            "hls",
            "-hls_time",
            "3",
            "-hls_segment_type",
            "fmp4",
            "-y",
            "/var/cache/jellyfin/transcodes/job.m3u8",
        ])
    }

    #[test]
    fn jellyfin_software_decode_vaapi_job_plans_and_adapts_to_cpu() {
        let job = jellyfin_amd_software_decode_job();
        let cap = required_capability(&job);
        let cpu_encoders = vec_s(&["libx264", "libx265"]);
        assert_eq!(
            plan_backend_adaptation(&job, &cap, BackendAdaptMode::All, &cpu_encoders, &[], &[],),
            Some(AdaptedTargetBackend::Cpu)
        );
        assert_eq!(
            plan_backend_adaptation(&job, &cap, BackendAdaptMode::Gpu, &cpu_encoders, &[], &[]),
            None,
            "CPU adaptation stays opt-in (mode `all`)"
        );

        let cpu = adapt_args_for_backend(&job, AdaptedTargetBackend::Cpu, None)
            .expect("adapt Jellyfin software-decode VA-API job to CPU");
        for gpu_only in [
            "-init_hw_device",
            "-filter_hw_device",
            "-rc_mode",
            "h264_vaapi",
        ] {
            assert!(
                !cpu.iter().any(|arg| arg == gpu_only),
                "'{gpu_only}' must be stripped: {cpu:?}"
            );
        }
        assert!(
            !cpu.iter().any(|arg| arg.contains("hwupload")),
            "upload filters must be stripped: {cpu:?}"
        );
        let encoder_idx = cpu
            .iter()
            .position(|arg| arg == "-codec:v:0")
            .expect("video codec flag kept");
        assert_eq!(
            &cpu[encoder_idx..encoder_idx + 4],
            ["-codec:v:0", "libx264", "-preset", "veryfast"]
        );
        let vf_idx = cpu.iter().position(|arg| arg == "-vf").expect("-vf kept");
        assert_eq!(
            cpu[vf_idx + 1],
            r"setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709,scale=trunc(min(max(iw\,ih*a)\,min(1920\,1080*a))/2)*2:trunc(min(max(iw/a\,ih)\,min(1920/a\,1080))/2)*2,format=nv12"
        );
        assert!(
            cpu.ends_with(&vec_s(&["-y", "/var/cache/jellyfin/transcodes/job.m3u8"])),
            "output untouched: {cpu:?}"
        );
    }

    #[test]
    fn required_cpu_adapt_features_flags_hwupload_vaapi_filter_nodes_only() {
        let job = jellyfin_amd_software_decode_job();
        assert_eq!(
            required_cpu_adapt_features(&job),
            vec![CPU_ADAPT_FEATURE_HWUPLOAD_VAAPI]
        );
        for feature in required_cpu_adapt_features(&job) {
            assert!(SUPPORTED_CPU_ADAPT_FEATURES.contains(&feature));
        }

        // Jellyfin's hardware-decode job (scale_vaapi) and plain hwupload need no new feature.
        let hw_decode = vec_s(&[
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128",
            "-hwaccel",
            "vaapi",
            "-hwaccel_output_format",
            "vaapi",
            "-i",
            "/srv/media/a.mkv",
            "-vf",
            "setparams=color_primaries=bt709,scale_vaapi=format=nv12",
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ]);
        assert!(required_cpu_adapt_features(&hw_decode).is_empty());
        let plain_upload = vec_s(&[
            "-i",
            "/srv/media/a.mkv",
            "-filter:v",
            "format=nv12,hwupload",
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ]);
        assert!(required_cpu_adapt_features(&plain_upload).is_empty());

        // Filtergraph flags with labels and stream specifiers are scanned too.
        let complex = vec_s(&[
            "-i",
            "/srv/media/a.mkv",
            "-filter_complex",
            "[0:v]format=nv12,hwupload_vaapi[out]",
            "-map",
            "[out]",
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ]);
        assert_eq!(
            required_cpu_adapt_features(&complex),
            vec![CPU_ADAPT_FEATURE_HWUPLOAD_VAAPI]
        );

        // The name inside option values, paths, or after `--` is not a filter.
        let not_filters = vec_s(&[
            "-i",
            "/srv/media/hwupload_vaapi.mkv",
            "-metadata",
            "comment=hwupload_vaapi",
            "-c:v",
            "libx264",
            "out.m3u8",
            "--",
            "-vf",
            "hwupload_vaapi",
        ]);
        assert!(required_cpu_adapt_features(&not_filters).is_empty());
    }

    #[test]
    fn adapt_args_for_cpu_applies_operator_preset() {
        let vaapi = vec_s(&[
            "-vaapi_device",
            "/dev/dri/renderD128",
            "-i",
            "/srv/media/a.mkv",
            "-vf",
            "format=nv12,hwupload",
            "-c:v",
            "h264_vaapi",
            "out.m3u8",
        ]);
        let expected = |preset: &str| {
            vec_s(&[
                "-i",
                "/srv/media/a.mkv",
                "-vf",
                "format=nv12",
                "-c:v",
                "libx264",
                "-preset",
                preset,
                "out.m3u8",
            ])
        };
        assert_eq!(
            adapt_args_for_cpu(&vaapi, None).unwrap(),
            expected(DEFAULT_CPU_PRESET)
        );
        assert_eq!(
            adapt_args_for_cpu(&vaapi, None).unwrap(),
            adapt_args_for_backend(&vaapi, AdaptedTargetBackend::Cpu, None).unwrap()
        );
        assert_eq!(
            adapt_args_for_cpu(&vaapi, Some(" SuperFast ")).unwrap(),
            expected("superfast")
        );
        assert!(adapt_args_for_cpu(&vaapi, Some("p4")).is_err());
        assert!(adapt_args_for_cpu(&vaapi, Some("")).is_err());

        // A preset already in the job is replaced by the operator's choice; without one, a valid
        // preset is kept and an invalid (e.g. NVENC `p4`) preset becomes the default.
        let with_preset = |preset: &str| {
            vec_s(&[
                "-i",
                "/srv/media/a.mkv",
                "-c:v",
                "h264_nvenc",
                "-preset",
                preset,
                "out.m3u8",
            ])
        };
        let preset_of = |args: Vec<String>| {
            let idx = args.iter().position(|arg| arg == "-preset").unwrap();
            args[idx + 1].clone()
        };
        assert_eq!(
            preset_of(adapt_args_for_cpu(&with_preset("p4"), Some("superfast")).unwrap()),
            "superfast"
        );
        assert_eq!(
            preset_of(adapt_args_for_cpu(&with_preset("slow"), Some("superfast")).unwrap()),
            "superfast"
        );
        assert_eq!(
            preset_of(adapt_args_for_cpu(&with_preset("slow"), None).unwrap()),
            "slow"
        );
        assert_eq!(
            preset_of(adapt_args_for_cpu(&with_preset("p4"), None).unwrap()),
            DEFAULT_CPU_PRESET
        );
    }

    #[test]
    fn apply_vaapi_max_bframes_caps_output_vaapi_encoders_only() {
        // Stream specifiers are carried over, and every VA-API output gets its own cap.
        assert_eq!(
            apply_vaapi_max_bframes(
                &[
                    "-i",
                    "/srv/media/a.mkv",
                    "-codec:v:0",
                    "h264_vaapi",
                    "-b:v",
                    "8M",
                    "a.m3u8",
                    "-c:v",
                    "hevc_vaapi",
                    "b.mkv",
                    "-vcodec",
                    "av1_vaapi",
                    "c.mkv",
                ],
                0,
            ),
            vec_s(&[
                "-i",
                "/srv/media/a.mkv",
                "-codec:v:0",
                "h264_vaapi",
                "-bf:v:0",
                "0",
                "-b:v",
                "8M",
                "a.m3u8",
                "-c:v",
                "hevc_vaapi",
                "-bf:v",
                "0",
                "b.mkv",
                "-vcodec",
                "av1_vaapi",
                "-bf:v",
                "0",
                "c.mkv",
            ])
        );
        assert_eq!(
            apply_vaapi_max_bframes(
                &["-i", "/srv/media/a.mkv", "-c:v", "H264_VAAPI", "out.m3u8"],
                2,
            ),
            vec_s(&[
                "-i",
                "/srv/media/a.mkv",
                "-c:v",
                "H264_VAAPI",
                "-bf:v",
                "2",
                "out.m3u8",
            ])
        );

        // Unchanged: software or other hardware encoders, an explicit -bf, no input,
        // input-side codec options, option values, and anything after `--`.
        let unchanged: [&[&str]; 7] = [
            &["-i", "/srv/media/a.mkv", "-c:v", "libx264", "out.m3u8"],
            &["-i", "/srv/media/a.mkv", "-c:v", "h264_qsv", "out.m3u8"],
            &[
                "-i",
                "/srv/media/a.mkv",
                "-c:v",
                "h264_vaapi",
                "-bf:v",
                "3",
                "out.m3u8",
            ],
            &["-c:v", "h264_vaapi", "out.m3u8"],
            &["-c:v", "h264_vaapi", "-i", "/srv/media/a.mkv", "out.m3u8"],
            &[
                "-i",
                "/srv/media/a.mkv",
                "-metadata",
                "-c:v",
                "-c:v",
                "libx264",
                "out.m3u8",
            ],
            &[
                "-i",
                "/srv/media/a.mkv",
                "-c:v",
                "libx264",
                "out.m3u8",
                "--",
                "-c:v",
                "h264_vaapi",
            ],
        ];
        for args in unchanged {
            assert_eq!(apply_vaapi_max_bframes(args, 0), vec_s(args), "{args:?}");
        }
    }
}
