# AetherFlow shared helpers: symlink-safe copy and restore of app state directories.
# Sourced by packages/common.sh; do not execute directly.

# Names the filter for an app's state directory. Keep in sync with RuntimeFilter::for_target in
# backend-rs/crates/af-runner/src/package_lifecycle/snapshot_policy.rs. That file also filters
# program trees under /opt; those are left out here because installers roll back from this copy.
af_state_snapshot_filter_for_path() {
    local norm="${1%/}"
    case "$norm" in
        */var/lib/plexmediaserver) printf 'plex\n' ;;
        */var/lib/jellyfin|*/var/lib/emby|*/var/lib/emby-server) printf 'media-server\n' ;;
        */var/lib/silo) printf 'silo\n' ;;
        */var/www/nextcloud|*/var/www/html/nextcloud) printf 'nextcloud\n' ;;
        */var/lib/paperless) printf 'paperless\n' ;;
        */var/lib/calibre-library) printf 'calibre\n' ;;
        */var/lib/copyparty) printf 'copyparty\n' ;;
        */var/lib/gokapi) printf 'gokapi\n' ;;
        */var/lib/code-server) printf 'code-server\n' ;;
        */var/lib/changedetection) printf 'changedetection\n' ;;
        */var/lib/novnc|*/var/lib/kasmvnc|*/var/lib/mcvnc|*/var/lib/tailremote) printf 'vnc-home\n' ;;
        */var/lib/syncthing) printf 'syncthing\n' ;;
        */var/lib/nextcloud) printf 'nextcloud-data\n' ;;
        */var/www/bookstack) printf 'bookstack-www\n' ;;
        */etc/open-webui) printf 'open-webui-etc\n' ;;
        */etc/dagu) printf 'dagu-etc\n' ;;
        */etc/stirling-pdf) printf 'stirling-pdf-etc\n' ;;
        */etc/pihole) printf 'pihole-etc\n' ;;
        */var/lib/autobrr|*/var/lib/bazarr|*/var/lib/bookstack|*/var/lib/dagu|*/var/lib/deluge|\
        */var/lib/dispatcharr|*/var/lib/gitea|*/var/lib/homebox|*/var/lib/invidious|*/var/lib/jellyseerr|\
        */var/lib/kapowarr|*/var/lib/kiwix|*/var/lib/lidarr|*/var/lib/listenarr|*/var/lib/mchub|*/var/lib/mediamtx|\
        */var/lib/memos|*/var/lib/metube|*/var/lib/mopidy|*/var/lib/mylar3|*/var/lib/n8n|*/var/lib/navidrome|\
        */var/lib/nodered|*/var/lib/ntfy|*/var/lib/nzbget|*/var/lib/ollama|*/var/lib/open-webui|*/var/lib/opengist|\
        */var/lib/overseerr|*/var/lib/owncast|*/var/lib/photoprism|*/var/lib/piped|*/var/lib/prometheus|\
        */var/lib/prowlarr|*/var/lib/pufferpanel|*/var/lib/pyload|*/var/lib/qbittorrent|*/var/lib/qui|\
        */var/lib/radarr|*/var/lib/rclone|*/var/lib/readarr|*/var/lib/readeck|*/var/lib/rtorrent|*/var/lib/sabnzbd|\
        */var/lib/sonarr|*/var/lib/stash|*/var/lib/stirling-pdf|*/var/lib/tautulli|*/var/lib/thelounge|\
        */var/lib/threadfin|*/var/lib/transmission-daemon|*/var/lib/trilium|*/var/lib/tuwunel|*/var/lib/upsnap|\
        */var/lib/vaultwarden|*/var/lib/vikunja)
            printf '%s\n' "${norm##*/}" ;;
        *) return 1 ;;
    esac
}

af_filtered_state_snapshot_op() {
    python3 -I - "$@" <<'PYEOF'
import contextlib, ctypes, errno, os, re, resource, secrets, signal, stat, sys, time

O_DIRECTORY, O_NOFOLLOW, O_NONBLOCK = os.O_DIRECTORY, os.O_NOFOLLOW, os.O_NONBLOCK
O_CLOEXEC = getattr(os, "O_CLOEXEC", 0)
DIR_FLAGS = os.O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC
CRIT_SIGS = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP, signal.SIGQUIT)

# Keep in sync with MAX_RESTORE_WALK_DEPTH in backend-rs/crates/af-runner/src/package_lifecycle/runtime_snapshot.rs
MAX_RESTORE_WALK_DEPTH = 4096
PATH_MAX_BYTES = 4096
sys.setrecursionlimit(max(sys.getrecursionlimit(), MAX_RESTORE_WALK_DEPTH * 2 + 100))
with contextlib.suppress(OSError, ValueError):
    _soft_nofile, _hard_nofile = resource.getrlimit(resource.RLIMIT_NOFILE)
    if _hard_nofile != resource.RLIM_INFINITY and _soft_nofile < _hard_nofile:
        resource.setrlimit(resource.RLIMIT_NOFILE, (_hard_nofile, _hard_nofile))
    elif _hard_nofile == resource.RLIM_INFINITY and _soft_nofile < MAX_RESTORE_WALK_DEPTH * 3 + 256:
        resource.setrlimit(resource.RLIMIT_NOFILE, (MAX_RESTORE_WALK_DEPTH * 3 + 256, _hard_nofile))

PROTECTED_EXACT = frozenset(("", "/", "/etc", "/opt", "/srv", "/var", "/var/lib", "/var/www", "/home", "/usr", "/data"))

# Keep in sync with RuntimeFilter::excludes in backend-rs/crates/af-runner/src/package_lifecycle/snapshot_policy.rs
VALID_FILTERS = (
    "plex", "media-server", "silo", "nextcloud", "paperless", "calibre",
    "copyparty", "gokapi", "code-server", "changedetection", "vnc-home", "syncthing",
)
_ASCII_LOWER = str.maketrans("ABCDEFGHIJKLMNOPQRSTUVWXYZ", "abcdefghijklmnopqrstuvwxyz")
PLEX_ROOT = ("Library", "Application Support", "Plex Media Server")
PLEX_EXCLUDES = frozenset(("Cache", "Media", "Metadata", "Codecs", "Crash Reports", "Diagnostics", "Logs", "Updates"))
PLEX_PLUGIN_EXCLUDES = (
    "Caches",
    "Databases/com.plexapp.plugins.library.db-2*",
    "Databases/com.plexapp.plugins.library.blobs.db-2*",
)
MEDIA_SERVER_EXCLUDES = frozenset((
    "cache", ".cache", "transcodes", "transcoding-temp", "metadata", "trickplay",
    "subtitles", "attachments", "keyframes", "backups", "sqlitebackups", "log", "logs", "recordings",
))
SILO_EXCLUDES = frozenset(("cache", "downloads", "transcode", "transcodes", "log", "logs", "artwork"))
PAPERLESS_EXCLUDES = frozenset(("media", "consume", "export", "data/index", "data/llm_index"))
CALIBRE_KEEP_EXTS = frozenset((".db", ".db-wal", ".db-shm", ".json", ".conf", ".ini", ".yaml", ".yml", ".toml", ".cfg"))
RECEIPT_NAMES = frozenset((".af-version", ".af-components.json"))
# (parent directory, the only entries kept in it); everything below other directories is kept.
# No line below may be a lone "}": tests cut shell functions out of this file at the first one.
CODE_SERVER_KEEP = dict((
    ((), ("data", ".config", "extensions")),
    (("data",), ("User", "Machine")),
    (("data", "User"), ("settings.json", "keybindings.json", "tasks.json", "snippets")),
    ((".config",), ("code-server",)),
    (("extensions",), ("extensions.json", ".obsolete")),
))
VNC_HOME_KEEP = dict((
    ((), (".vnc", ".kasmpasswd", ".local", *RECEIPT_NAMES)),
    ((".local",), ("share",)),
    ((".local", "share"), ("mcvnc",)),
))
# Patterns relative to the state directory; "*" matches any run of characters inside one name.
# Keep in sync with BULK_PAYLOADS in snapshot_policy.rs, which explains each entry.
BULK_EXCLUDES = dict((
    ("qbittorrent", ("Downloads", ".cache")),
    ("deluge", ("Downloads",)),
    ("transmission-daemon", ("downloads", "Downloads")),
    ("rtorrent", ("downloads",)),
    ("sabnzbd", ("Downloads",)),
    ("nzbget", ("dst", "inter", "tmp", "completed", "intermediate")),
    ("pyload", ("Downloads",)),
    ("metube", ("downloads", "temp")),
    ("kapowarr", ("temp_downloads",)),
    ("sonarr", ("MediaCover", "Backups", "logs")),
    ("radarr", ("MediaCover", "Backups", "logs")),
    ("lidarr", ("MediaCover", "Backups", "logs")),
    ("readarr", ("MediaCover", "Backups", "logs")),
    ("prowlarr", ("MediaCover", "Backups", "logs")),
    ("bazarr", ("backup", "cache", "log")),
    ("listenarr", ("config/cache",)),
    ("mylar3", ("cache", "logs", "backup")),
    ("overseerr", ("cache", "logs")),
    ("jellyseerr", ("cache", "logs")),
    ("tautulli", ("backups", "cache", "exports", "logs")),
    ("autobrr", ("autobrr.db_sv*.backup", "logs")),
    ("qui", ("backups", "qui-*.db", "logs")),
    ("threadfin", ("conf/backup", "conf/cache", "temp")),
    ("navidrome", ("music", "cache")),
    ("mopidy", ("local/images",)),
    ("dispatcharr", ("media/cached_epg", "media/cached_m3u", "cache", "logo_cache", "logs", "backups", "recordings")),
    ("owncast", ("data/hls", "data/tmp")),
    ("mediamtx", ("recordings",)),
    ("kiwix", ("zim",)),
    ("stash", ("generated", "cache", "blobs", "backups")),
    ("photoprism", ("originals", "import", "storage/cache", "storage/sidecar", "storage/backup", "storage/backups")),
    ("piped", (".cargo", ".cache", ".gradle", ".local", ".npm", "tools", "rust-toolchain-*", "backend-build-*")),
    ("invidious", (".cache", "cache")),
    ("nextcloud-data", ("data",)),
    ("rclone", ("cache",)),
    ("vikunja", ("files",)),
    ("homebox", ("data",)),
    ("readeck", ("bookmarks",)),
    ("memos", ("assets", ".thumbnail_cache")),
    ("trilium", ("backup", "log", "tmp", "anonymized-db")),
    ("opengist", ("repos", "tmp", "opengist.index")),
    ("gitea", (
        "data/gitea-repositories",
        "data/lfs",
        "data/packages",
        "data/attachments",
        "data/actions_artifacts",
        "data/actions_log",
        "data/repo-archive",
        "data/indexers",
        "data/tmp",
        "log",
    )),
    ("vaultwarden", ("data/attachments", "data/sends", "data/icon_cache", "data/tmp")),
    ("bookstack", ("storage-uploads", "public-uploads", "backups")),
    ("bookstack-www", ("storage/uploads", "public/uploads")),
    ("stirling-pdf", ("storage", "tmp", "pipeline/watchedFolders", "pipeline/finishedFolders", "logs")),
    ("n8n", (".n8n/binaryData", ".n8n/storage", ".n8n/.cache", ".cache")),
    ("nodered", (".npm",)),
    ("ntfy", ("attachments",)),
    ("thelounge", ("uploads", "storage")),
    ("tuwunel", ("media",)),
    ("ollama", ("models",)),
    ("open-webui", ("cache", "uploads")),
    ("open-webui-etc", (".bootstrap-admin.env",)),
    ("dagu-etc", (".initial-admin.password",)),
    ("dagu", ("logs", "data/dag-runs", "data/artifacts", "initial-admin.password")),
    ("stirling-pdf-etc", ("initial-admin-credentials.txt",)),
    ("prometheus", ("01*",)),
    ("pihole-etc", ("gravity_old.db", "gravity_backups", "listsCache")),
    ("upsnap", ("pb_data/backups",)),
    ("mchub", ("backups",)),
    ("pufferpanel", ("servers", "backups", "cache", "binaries")),
))
VALID_FILTERS += tuple(BULK_EXCLUDES)


def matches_pattern(rel_parts, pattern):
    parts = pattern.split("/")
    if len(parts) != len(rel_parts):
        return False
    for name, part in zip(rel_parts, parts):
        prefix, star, suffix = part.partition("*")
        if not star:
            if name != part:
                return False
        elif len(name) < len(prefix) + len(suffix) or not name.startswith(prefix) or not name.endswith(suffix):
            return False
    return True


def is_uuid_like(name):
    return len(name) == 36 and all(c == "-" if i in (8, 13, 18, 23) else c in "0123456789abcdefABCDEF" for i, c in enumerate(name))


def is_excluded(filter_name, rel_parts, is_dir):
    if not filter_name or not rel_parts:
        return False
    name = rel_parts[-1]
    lower = name.translate(_ASCII_LOWER)
    if filter_name == "plex":
        if rel_parts[:3] != PLEX_ROOT:
            return False
        if len(rel_parts) == 4:
            return name in PLEX_EXCLUDES
        return rel_parts[3:4] == ("Plug-in Support",) and any(matches_pattern(rel_parts[4:], p) for p in PLEX_PLUGIN_EXCLUDES)
    if filter_name == "media-server":
        return is_dir and lower in MEDIA_SERVER_EXCLUDES
    if filter_name == "silo":
        return lower in SILO_EXCLUDES
    if filter_name == "nextcloud":
        return len(rel_parts) == 1 and (name == "data" or name.startswith("updater-"))
    if filter_name == "paperless":
        return "/".join(rel_parts) in PAPERLESS_EXCLUDES
    if filter_name == "calibre":
        if is_dir or name in RECEIPT_NAMES:
            return False
        dot = lower.rfind(".")
        ext = lower[dot:] if dot > 0 else ""
        return ext not in CALIBRE_KEEP_EXTS
    if filter_name == "copyparty":
        return rel_parts == ("files",) or (is_dir and len(rel_parts) == 3 and rel_parts[0] == "hist" and name in ("th", "ac"))
    if filter_name == "gokapi":
        if is_dir or len(rel_parts) != 2 or rel_parts[0] != "data":
            return False
        base = next((name.removesuffix(s) for s in ("-wal", "-shm", "-journal") if name.endswith(s)), name)
        return not (name.startswith("gokapi.sqlite") or base.endswith((".sqlite", ".sqlite3", ".db")))
    if filter_name in ("code-server", "vnc-home"):
        keep = (CODE_SERVER_KEEP if filter_name == "code-server" else VNC_HOME_KEEP).get(rel_parts[:-1])
        return keep is not None and name not in keep
    if filter_name == "changedetection":
        if matches_pattern(rel_parts, "changedetection-backup-*.zip"):
            return True
        if len(rel_parts) < 2 or not is_uuid_like(rel_parts[0]):
            return False
        return is_dir or len(rel_parts) != 2 or name not in ("watch.json", "tag.json", "history.txt")
    if filter_name == "syncthing":
        return is_dir and len(rel_parts) == 1 and name not in (".local", ".config") and not name.startswith("index-")
    return any(matches_pattern(rel_parts, pattern) for pattern in BULK_EXCLUDES.get(filter_name, ()))


_RENAMEAT2 = None
RENAME_NOREPLACE = 1
with contextlib.suppress(OSError, AttributeError):
    _libc = ctypes.CDLL(None, use_errno=True)
    _RENAMEAT2 = _libc.renameat2
    _RENAMEAT2.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int, ctypes.c_char_p, ctypes.c_uint]
    _RENAMEAT2.restype = ctypes.c_int


def renameat_noreplace(src_dir_fd, src_name, dst_dir_fd, dst_name):
    if _RENAMEAT2 is not None:
        ctypes.set_errno(0)
        rc = _RENAMEAT2(src_dir_fd, os.fsencode(src_name), dst_dir_fd, os.fsencode(dst_name), RENAME_NOREPLACE)
        if rc == 0:
            return
        err = ctypes.get_errno()
        if err not in (errno.EINVAL, errno.ENOSYS, errno.EOPNOTSUPP):
            raise OSError(err, os.strerror(err), dst_name)
    # Fallback for filesystems without RENAME_NOREPLACE (e.g. NFS or FUSE).
    try:
        os.lstat(dst_name, dir_fd=dst_dir_fd)
    except FileNotFoundError:
        os.rename(src_name, dst_name, src_dir_fd=src_dir_fd, dst_dir_fd=dst_dir_fd)
        return
    raise OSError(errno.EEXIST, os.strerror(errno.EEXIST), dst_name)


TEST_RENAME_FAULTS, TEST_LOOKUPS = {}, {}


def lookup_id(dir_fd, name):
    """(device, inode) of an entry, None when it is absent, "unknown" when the lookup itself fails."""
    if (dir_fd, name) in TEST_LOOKUPS:
        return TEST_LOOKUPS[dir_fd, name]
    try:
        st = os.lstat(name, dir_fd=dir_fd)
        return st.st_dev, st.st_ino
    except FileNotFoundError:
        return None
    except OSError:
        return "unknown"


def checked_rename(src_dir_fd, src_name, dst_dir_fd, dst_name, noreplace=False):
    # NFS and FUSE can report an error for a rename that was carried out. It counts as done when
    # the same inode is now at the destination and the source is gone.
    src_id = lookup_id(src_dir_fd, src_name)
    try:
        if noreplace:
            renameat_noreplace(src_dir_fd, src_name, dst_dir_fd, dst_name)
        else:
            os.rename(src_name, dst_name, src_dir_fd=src_dir_fd, dst_dir_fd=dst_dir_fd)
        if dst_name in TEST_RENAME_FAULTS:
            err, stale = TEST_RENAME_FAULTS.pop(dst_name)
            if "src" in stale:
                TEST_LOOKUPS[src_dir_fd, src_name] = src_id
            if "dst" in stale:
                TEST_LOOKUPS[dst_dir_fd, dst_name] = None
            raise OSError(err, os.strerror(err), dst_name)
    except OSError:
        if not isinstance(src_id, tuple) or lookup_id(dst_dir_fd, dst_name) != src_id or lookup_id(src_dir_fd, src_name) is not None:
            raise


def warn(msg):
    # sys.stderr is None when fd 2 is closed. A lost warning must never change what a restore does.
    with contextlib.suppress(OSError, AttributeError, ValueError):
        sys.stderr.write(f"[WARN] {msg}\n")
        sys.stderr.flush()


def fail(msg):
    sys.stderr.write(f"[ERROR] {msg}\n")
    sys.stderr.flush()
    raise SystemExit(1)


def format_exc_detail(exc):
    if isinstance(exc, OSError):
        return f"{exc.strerror} ({exc.filename})" if exc.filename else (exc.strerror or type(exc).__name__)
    return str(exc) or type(exc).__name__


def fsync_dir(fd):
    with contextlib.suppress(OSError):
        os.fsync(fd)


def write_recovery_note(stage_fd, norm_target, backup_src, stage_path):
    fd = os.open("RECOVERY", os.O_WRONLY | os.O_CREAT | os.O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0o600, dir_fd=stage_fd)
    try:
        note = (
            f"This restore of {norm_target} was interrupted before completion.\n"
            f"Target: {norm_target}\nBackup: {backup_src}\nStage: {stage_path}\n"
            f"{stage_path}/previous, if present, holds the data from before the restore; "
            f"some excluded payloads may already be under {norm_target}.\n"
            "Inspect both locations before moving or deleting anything.\n"
        ).encode("utf-8")
        pos = 0
        while pos < len(note):
            pos += os.write(fd, note[pos:])
        os.fsync(fd)
    finally:
        os.close(fd)
    fsync_dir(stage_fd)


def remove_recovery_note(stage_fd):
    with contextlib.suppress(FileNotFoundError):
        os.unlink("RECOVERY", dir_fd=stage_fd)
    fsync_dir(stage_fd)


def warn_leftover_recovery_stages(parent_fd, target_name, norm_parent, norm_target, euid):
    prefix = f".{target_name}.af-restore."
    with contextlib.suppress(OSError):
        for entry in sorted(os.listdir(parent_fd)):
            if not entry.startswith(prefix):
                continue
            with contextlib.suppress(OSError):
                st = os.lstat(entry, dir_fd=parent_fd)
                if not stat.S_ISDIR(st.st_mode) or st.st_uid != euid or stat.S_IMODE(st.st_mode) != 0o700:
                    continue
                dfd = os.open(entry, DIR_FLAGS, dir_fd=parent_fd)
                try:
                    dst = os.fstat(dfd)
                    if stat.S_ISDIR(dst.st_mode) and dst.st_uid == euid and stat.S_IMODE(dst.st_mode) == 0o700:
                        if stat.S_ISREG(os.lstat("RECOVERY", dir_fd=dfd).st_mode):
                            warn(f"Found interrupted restore staging directory for {norm_target} at {norm_parent}/{entry}; inspect {norm_parent}/{entry}/RECOVERY and {norm_parent}/{entry}/previous before deleting")
                finally:
                    os.close(dfd)


def unescape_mountinfo(path):
    return re.sub(r"\\([0-7]{3})", lambda m: chr(int(m.group(1), 8)), path)


def path_is_or_contains_mountpoint(norm_path):
    prefix = norm_path + "/"
    try:
        with open("/proc/self/mountinfo", "r", encoding="utf-8", errors="replace") as fh:
            for line in fh:
                parts = line.split()
                if len(parts) >= 5:
                    mp = unescape_mountinfo(parts[4])
                    if mp == norm_path or mp.startswith(prefix):
                        return True
    except OSError:
        return False
    return False


def open_parent_nofollow(parts, create):
    cur_fd = os.open("/", DIR_FLAGS)
    try:
        for comp in parts:
            try:
                nxt_fd = os.open(comp, DIR_FLAGS, dir_fd=cur_fd)
            except FileNotFoundError:
                if not create:
                    os.close(cur_fd)
                    return None
                with contextlib.suppress(FileExistsError):
                    os.mkdir(comp, 0o777, dir_fd=cur_fd)
                nxt_fd = os.open(comp, DIR_FLAGS, dir_fd=cur_fd)
            os.close(cur_fd)
            cur_fd = nxt_fd
        return cur_fd
    except BaseException:
        os.close(cur_fd)
        raise


def open_rel_nofollow(root_fd, rel_parts):
    cur_fd = os.dup(root_fd)
    try:
        for comp in rel_parts:
            nxt_fd = os.open(comp, DIR_FLAGS, dir_fd=cur_fd)
            os.close(cur_fd)
            cur_fd = nxt_fd
        return cur_fd
    except BaseException:
        os.close(cur_fd)
        raise


def format_depth_path(base_path, rel_path, depth):
    comps = [c for c in rel_path.split("/") if c] if rel_path else []
    if not comps:
        return f"{base_path} ({depth} levels)"
    if len(comps) <= 6:
        return f"{base_path}/{'/'.join(comps)} ({depth} levels)"
    return f"{base_path}/{comps[0]}/{comps[1]}/…/{comps[-2]}/{comps[-1]} ({depth} levels)"


def check_depth_at(dir_fd, name, depth=0, rel_path="", root_label="",
                   guidance="no files were changed; remove or flatten this directory, then retry",
                   filter_name="", rel_parts=()):
    try:
        st = os.lstat(name, dir_fd=dir_fd)
    except FileNotFoundError:
        return
    is_dir = stat.S_ISDIR(st.st_mode)
    if filter_name and rel_parts and is_excluded(filter_name, rel_parts, is_dir):
        return
    if not is_dir:
        return
    if depth > MAX_RESTORE_WALK_DEPTH:
        raise OSError(errno.ELOOP, f"Directory nesting exceeds maximum depth ({MAX_RESTORE_WALK_DEPTH}); {guidance}", format_depth_path(root_label or name, rel_path, depth))
    sub_fd = os.open(name, DIR_FLAGS, dir_fd=dir_fd)
    try:
        for child in os.listdir(sub_fd):
            child_rel = f"{rel_path}/{child}" if rel_path else child
            check_depth_at(sub_fd, child, depth=depth + 1, rel_path=child_rel, root_label=root_label or name, guidance=guidance, filter_name=filter_name, rel_parts=rel_parts + (child,))
    finally:
        os.close(sub_fd)


def rmtree_at(dir_fd, name, root_dev=None, depth=0, rel_path="", root_label=""):
    try:
        st = os.lstat(name, dir_fd=dir_fd)
    except FileNotFoundError:
        return
    if not stat.S_ISDIR(st.st_mode):
        os.unlink(name, dir_fd=dir_fd)
        return
    if depth > MAX_RESTORE_WALK_DEPTH:
        raise OSError(errno.ELOOP, f"Directory nesting exceeds maximum depth ({MAX_RESTORE_WALK_DEPTH}); remove or flatten this directory, then retry", format_depth_path(root_label or name, rel_path, depth))
    if root_dev is not None and st.st_dev != root_dev:
        raise OSError(errno.EXDEV, "Refusing to cross filesystem boundary during cleanup", name)
    sub_fd = os.open(name, DIR_FLAGS, dir_fd=dir_fd)
    try:
        sub_st = os.fstat(sub_fd)
        cur_dev = sub_st.st_dev if root_dev is None else root_dev
        if sub_st.st_dev != cur_dev:
            raise OSError(errno.EXDEV, "Refusing to cross filesystem boundary during cleanup", name)
        if (stat.S_IMODE(sub_st.st_mode) & 0o700) != 0o700:
            with contextlib.suppress(OSError):
                os.fchmod(sub_fd, stat.S_IMODE(sub_st.st_mode) | 0o700)
        for child in os.listdir(sub_fd):
            child_rel = f"{rel_path}/{child}" if rel_path else child
            rmtree_at(sub_fd, child, root_dev=cur_dev, depth=depth + 1, rel_path=child_rel, root_label=root_label or name)
    finally:
        os.close(sub_fd)
    os.rmdir(name, dir_fd=dir_fd)


def rmtree_contents_at(dir_fd, root_label=""):
    dir_st = os.fstat(dir_fd)
    for child in os.listdir(dir_fd):
        rmtree_at(dir_fd, child, root_dev=dir_st.st_dev, root_label=root_label)


def copy_reg_sparse(src_fd, dst_fd, size):
    os.ftruncate(dst_fd, size)
    if size <= 0:
        return
    seek_data, seek_hole = getattr(os, "SEEK_DATA", None), getattr(os, "SEEK_HOLE", None)
    use_seek = seek_data is not None and seek_hole is not None

    def copy_extent(start, end):
        pos, cfr = start, getattr(os, "copy_file_range", None)
        while pos < end:
            chunk_len = min(end - pos, 1024 * 1024)
            if cfr is not None:
                try:
                    copied = cfr(src_fd, dst_fd, chunk_len, offset_src=pos, offset_dst=pos)
                    if copied > 0:
                        pos += copied
                        continue
                    # copy_file_range returned 0 before end of extent; fall back to pread/pwrite.
                    cfr = None
                except OSError as exc:
                    if exc.errno in (errno.EXDEV, errno.ENOSYS, errno.EOPNOTSUPP, errno.EINVAL, errno.EPERM):
                        cfr = None
                    else:
                        raise
            data = os.pread(src_fd, min(chunk_len, 65536), pos)
            if not data:
                raise OSError(errno.EIO, "Unexpected EOF during backup restore")
            if data.count(0) != len(data):
                written_total, view = 0, memoryview(data)
                while written_total < len(data):
                    n = os.pwrite(dst_fd, view[written_total:], pos + written_total)
                    if n <= 0:
                        raise OSError(errno.EIO, "Short write during backup restore")
                    written_total += n
            pos += len(data)

    if use_seek:
        offset = 0
        try:
            while offset < size:
                try:
                    data_start = os.lseek(src_fd, offset, seek_data)
                except OSError as exc:
                    if exc.errno == errno.ENXIO:
                        return
                    raise
                if data_start >= size:
                    return
                try:
                    hole_start = os.lseek(src_fd, data_start, seek_hole)
                except OSError:
                    hole_start = size
                extent_end = min(hole_start, size)
                if extent_end <= data_start:
                    return
                copy_extent(data_start, extent_end)
                offset = extent_end
            return
        except OSError as exc:
            if exc.errno not in (errno.EINVAL, errno.EOPNOTSUPP, errno.ENOSYS):
                raise
    copy_extent(0, size)


def list_allowed_xattrs(fd, euid):
    if not hasattr(os, "listxattr"):
        return [], [], []
    try:
        names = os.listxattr(fd)
    except OSError:
        return [], [], []
    user_attrs, acl_attrs, cap_attrs = [], [], []
    for name in names:
        if name.startswith("user."):
            user_attrs.append(name)
        elif name in ("system.posix_acl_access", "system.posix_acl_default"):
            acl_attrs.append(name)
        elif euid == 0 and name == "security.capability":
            cap_attrs.append(name)
    return user_attrs, acl_attrs, cap_attrs


def copy_xattr_list(src_fd, dst_fd, names):
    if not names or not hasattr(os, "getxattr") or not hasattr(os, "setxattr"):
        return
    for name in names:
        try:
            os.setxattr(dst_fd, name, os.getxattr(src_fd, name))
        except OSError as exc:
            if exc.errno in (errno.EOPNOTSUPP, errno.ENOTSUP, errno.ENODATA, errno.EPERM, errno.EACCES, errno.ENOSYS):
                continue
            raise


def copy_entry_at(src_dir_fd, src_name, dst_dir_fd, dst_name, euid, restored_root_fd, rel_path, seen_inodes,
                  depth=0, root_label="", filter_name="", rel_parts=(), skip_af_backup=False,
                  depth_guidance="no files were changed; remove or flatten this directory, then retry",
                  copy_swap_hook=None):
    st = os.lstat(src_name, dir_fd=src_dir_fd)
    is_dir = stat.S_ISDIR(st.st_mode)
    if filter_name and rel_parts and is_excluded(filter_name, rel_parts, is_dir):
        return
    mode, ns_times = stat.S_IMODE(st.st_mode), (st.st_atime_ns, st.st_mtime_ns)

    if stat.S_ISLNK(st.st_mode):
        os.symlink(os.readlink(src_name, dir_fd=src_dir_fd), dst_name, dir_fd=dst_dir_fd)
        if euid == 0:
            os.chown(dst_name, st.st_uid, st.st_gid, dir_fd=dst_dir_fd, follow_symlinks=False)
        with contextlib.suppress(NotImplementedError, OSError):
            os.utime(dst_name, ns=ns_times, dir_fd=dst_dir_fd, follow_symlinks=False)
        return

    if is_dir:
        if depth > MAX_RESTORE_WALK_DEPTH:
            raise OSError(errno.ELOOP, f"Directory nesting exceeds maximum depth ({MAX_RESTORE_WALK_DEPTH}); {depth_guidance}", format_depth_path(root_label or src_name, rel_path, depth))
        if copy_swap_hook is not None and rel_parts:
            copy_swap_hook(src_dir_fd, src_name, rel_parts)
        os.mkdir(dst_name, 0o700, dir_fd=dst_dir_fd)
        src_sub_fd = os.open(src_name, DIR_FLAGS, dir_fd=src_dir_fd)
        try:
            dst_sub_fd = os.open(dst_name, DIR_FLAGS, dir_fd=dst_dir_fd)
            try:
                child_root_fd = dst_sub_fd if restored_root_fd is None else restored_root_fd
                for child in os.listdir(src_sub_fd):
                    if skip_af_backup and ".af-backup." in child:
                        continue
                    child_rel = child if not rel_path else f"{rel_path}/{child}"
                    copy_entry_at(src_sub_fd, child, dst_sub_fd, child, euid, child_root_fd, child_rel, seen_inodes, depth=depth + 1, root_label=root_label or src_name, filter_name=filter_name, rel_parts=rel_parts + (child,), skip_af_backup=skip_af_backup, depth_guidance=depth_guidance, copy_swap_hook=copy_swap_hook)
                user_x, acl_x, cap_x = list_allowed_xattrs(src_sub_fd, euid)
                if euid == 0:
                    os.fchown(dst_sub_fd, st.st_uid, st.st_gid)
                copy_xattr_list(src_sub_fd, dst_sub_fd, user_x)
                os.fchmod(dst_sub_fd, mode)
                copy_xattr_list(src_sub_fd, dst_sub_fd, acl_x)
                copy_xattr_list(src_sub_fd, dst_sub_fd, cap_x)
                with contextlib.suppress(OSError):
                    os.utime(dst_sub_fd, ns=ns_times)
            finally:
                os.close(dst_sub_fd)
        finally:
            os.close(src_sub_fd)
        return

    inode_key = (st.st_dev, st.st_ino)
    if st.st_nlink > 1 and restored_root_fd is not None and inode_key in seen_inodes:
        os.link(seen_inodes[inode_key], dst_name, src_dir_fd=restored_root_fd, dst_dir_fd=dst_dir_fd, follow_symlinks=False)
        return

    if stat.S_ISREG(st.st_mode):
        src_fd = os.open(src_name, os.O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC, dir_fd=src_dir_fd)
        try:
            src_fst = os.fstat(src_fd)
            if not stat.S_ISREG(src_fst.st_mode):
                raise OSError(errno.EINVAL, "Backup source changed type during copy", src_name)
            dst_fd = os.open(dst_name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0o600, dir_fd=dst_dir_fd)
            try:
                copy_reg_sparse(src_fd, dst_fd, src_fst.st_size)
                user_x, acl_x, cap_x = list_allowed_xattrs(src_fd, euid)
                if euid == 0:
                    os.fchown(dst_fd, st.st_uid, st.st_gid)
                copy_xattr_list(src_fd, dst_fd, user_x)
                os.fchmod(dst_fd, mode)
                copy_xattr_list(src_fd, dst_fd, acl_x)
                copy_xattr_list(src_fd, dst_fd, cap_x)
                with contextlib.suppress(OSError):
                    os.utime(dst_fd, ns=ns_times)
            finally:
                os.close(dst_fd)
        finally:
            os.close(src_fd)
        if st.st_nlink > 1 and restored_root_fd is not None and rel_path:
            seen_inodes[inode_key] = rel_path
        return

    if stat.S_ISFIFO(st.st_mode) or stat.S_ISSOCK(st.st_mode):
        old_umask = os.umask(0)
        try:
            if stat.S_ISFIFO(st.st_mode):
                os.mkfifo(dst_name, mode, dir_fd=dst_dir_fd)
            else:
                os.mknod(dst_name, stat.S_IFSOCK | mode, dir_fd=dst_dir_fd)
        finally:
            os.umask(old_umask)
        if euid == 0:
            os.chown(dst_name, st.st_uid, st.st_gid, dir_fd=dst_dir_fd, follow_symlinks=False)
        with contextlib.suppress(NotImplementedError, OSError):
            os.utime(dst_name, ns=ns_times, dir_fd=dst_dir_fd, follow_symlinks=False)
        if st.st_nlink > 1 and restored_root_fd is not None and rel_path:
            seen_inodes[inode_key] = rel_path
        return

    if stat.S_ISCHR(st.st_mode) or stat.S_ISBLK(st.st_mode):
        if euid != 0:
            warn(f"Skipping device node {src_name} during copy (requires root privileges)")
            return
        old_umask = os.umask(0)
        try:
            os.mknod(dst_name, stat.S_IFMT(st.st_mode) | mode, st.st_rdev, dir_fd=dst_dir_fd)
        except PermissionError as exc:
            warn(f"Skipping device node {src_name} during copy (mknod denied: {exc.strerror})")
            return
        finally:
            os.umask(old_umask)
        os.chown(dst_name, st.st_uid, st.st_gid, dir_fd=dst_dir_fd, follow_symlinks=False)
        with contextlib.suppress(NotImplementedError, OSError):
            os.utime(dst_name, ns=ns_times, dir_fd=dst_dir_fd, follow_symlinks=False)
        if st.st_nlink > 1 and restored_root_fd is not None and rel_path:
            seen_inodes[inode_key] = rel_path
        return

    warn(f"Skipping unsupported backup file type at {src_name} (mode={oct(st.st_mode)})")


def create_stage_dir(parent_fd, target_name, euid, force_verify_fail=False, force_open_fail=False):
    for _ in range(16):
        stage_name = f".{target_name}.af-restore.{secrets.token_hex(6)}"
        try:
            os.mkdir(stage_name, 0o700, dir_fd=parent_fd)
        except FileExistsError:
            continue
        try:
            if force_open_fail:
                raise OSError(errno.EMFILE, "Injected stage open failure", stage_name)
            stage_fd = os.open(stage_name, DIR_FLAGS, dir_fd=parent_fd)
        except BaseException:
            with contextlib.suppress(OSError):
                cur_st = os.lstat(stage_name, dir_fd=parent_fd)
                if stat.S_ISDIR(cur_st.st_mode) and cur_st.st_uid == euid and (stat.S_IMODE(cur_st.st_mode) & ~stat.S_ISGID) == 0o700:
                    os.rmdir(stage_name, dir_fd=parent_fd)
            raise
        try:
            if force_verify_fail:
                os.fchmod(stage_fd, 0o755)
            stage_st = os.fstat(stage_fd)
            if not stat.S_ISDIR(stage_st.st_mode) or stage_st.st_uid != euid:
                raise OSError(errno.EPERM, "Staging directory failed ownership verification", stage_name)
            cur_mode = stat.S_IMODE(stage_st.st_mode)
            if (cur_mode & ~stat.S_ISGID) != 0o700:
                raise OSError(errno.EPERM, "Staging directory failed mode verification", stage_name)
            # Clear inherited S_ISGID from setgid parent directories directly on the open fd.
            if cur_mode != 0o700:
                os.fchmod(stage_fd, 0o700)
                stage_st = os.fstat(stage_fd)
            if not stat.S_ISDIR(stage_st.st_mode) or stage_st.st_uid != euid or stat.S_IMODE(stage_st.st_mode) != 0o700 or os.listdir(stage_fd):
                raise OSError(errno.EPERM, "Staging directory failed ownership or mode verification", stage_name)
            return stage_name, stage_fd, stage_st
        except BaseException:
            with contextlib.suppress(OSError):
                st_fd = os.fstat(stage_fd)
                cur_st = os.lstat(stage_name, dir_fd=parent_fd)
                if (cur_st.st_dev, cur_st.st_ino) == (st_fd.st_dev, st_fd.st_ino):
                    os.rmdir(stage_name, dir_fd=parent_fd)
            os.close(stage_fd)
            raise
    raise OSError(errno.EEXIST, "Failed to allocate unique restore staging directory")


def cleanup_stage_dir(parent_fd, stage_name, stage_fd, stage_st, warn_if_tampered=False, root_label=""):
    rmtree_contents_at(stage_fd, root_label=root_label)
    try:
        cur_st = os.lstat(stage_name, dir_fd=parent_fd)
    except FileNotFoundError:
        if warn_if_tampered:
            warn(f"Restore staging directory {stage_name} disappeared before cleanup; restore stayed fd-pinned")
        return
    if (cur_st.st_dev, cur_st.st_ino) == (stage_st.st_dev, stage_st.st_ino):
        os.rmdir(stage_name, dir_fd=parent_fd)
    elif warn_if_tampered:
        warn(f"Restore staging directory {stage_name} was replaced before cleanup; refused to follow replacement")


def plant_blocker_dir(parent_fd, name, empty=False):
    os.mkdir(name, 0o700, dir_fd=parent_fd)
    if empty:
        return
    blk_fd = os.open(name, DIR_FLAGS, dir_fd=parent_fd)
    try:
        os.close(os.open("blocker", os.O_WRONLY | os.O_CREAT | os.O_EXCL | O_CLOEXEC, 0o600, dir_fd=blk_fd))
    finally:
        os.close(blk_fd)


def retain_exclusions_fd(old_root_fd, target_root_fd, filter_name, euid, root_label,
                         retain_swap_hook=None, fault_hook=None, revert_fail_rel=""):
    old_root_dev = os.fstat(old_root_fd).st_dev
    retained, created_parents, mid_retain_fired = [], [], False

    def ensure_target_parent_fd(parent_parts):
        cur_dst, cur_old = os.dup(target_root_fd), os.dup(old_root_fd)
        try:
            for idx, comp in enumerate(parent_parts):
                sub_parts = parent_parts[: idx + 1]
                full_sub = f"{root_label}/{'/'.join(sub_parts)}"
                nxt_old = os.open(comp, DIR_FLAGS, dir_fd=cur_old)
                try:
                    old_st = os.fstat(nxt_old)
                    if old_st.st_dev != old_root_dev:
                        raise OSError(errno.EXDEV, f"Refusing to cross filesystem boundary during retain: {full_sub}", full_sub)
                    if retain_swap_hook is not None:
                        retain_swap_hook("dst", cur_dst, comp, sub_parts)
                    try:
                        nxt_dst = os.open(comp, DIR_FLAGS, dir_fd=cur_dst)
                    except FileNotFoundError:
                        try:
                            os.mkdir(comp, 0o700, dir_fd=cur_dst)
                            nxt_dst = os.open(comp, DIR_FLAGS, dir_fd=cur_dst)
                        except OSError as mk_exc:
                            raise OSError(mk_exc.errno, mk_exc.strerror, full_sub)
                        try:
                            dst_st = os.fstat(nxt_dst)
                            if not stat.S_ISDIR(dst_st.st_mode) or dst_st.st_uid != euid or (stat.S_IMODE(dst_st.st_mode) & ~stat.S_ISGID) != 0o700:
                                raise OSError(errno.EPERM, "Created parent directory failed verification", full_sub)
                            created_parents.append((sub_parts, os.dup(nxt_dst), old_st))
                        except BaseException:
                            os.close(nxt_dst)
                            raise
                    except OSError as exc:
                        if exc.errno in (errno.ELOOP, errno.ENOTDIR):
                            raise OSError(exc.errno, f"Non-directory or symlink ancestor at {full_sub}", full_sub)
                        raise OSError(exc.errno, exc.strerror, full_sub)
                except BaseException:
                    os.close(nxt_old)
                    raise
                os.close(cur_old)
                os.close(cur_dst)
                cur_old, cur_dst = nxt_old, nxt_dst
            return cur_dst
        except BaseException:
            os.close(cur_dst)
            raise
        finally:
            os.close(cur_old)

    def walk(curr_old_fd, rel_parts, depth):
        nonlocal mid_retain_fired
        if depth > MAX_RESTORE_WALK_DEPTH:
            raise OSError(errno.ELOOP, f"Directory nesting exceeds maximum depth ({MAX_RESTORE_WALK_DEPTH}); remove or flatten this directory, then retry", format_depth_path(root_label, "/".join(rel_parts), depth))
        for name in sorted(os.listdir(curr_old_fd)):
            st = os.lstat(name, dir_fd=curr_old_fd)
            is_dir = stat.S_ISDIR(st.st_mode)
            child_parts = rel_parts + (name,)
            child_full = f"{root_label}/{'/'.join(child_parts)}"
            if is_excluded(filter_name, child_parts, is_dir):
                if st.st_dev != old_root_dev:
                    raise OSError(errno.EXDEV, f"Refusing to move excluded payload across filesystem boundary: {child_full}", child_full)
                dst_pfd = ensure_target_parent_fd(rel_parts)
                try:
                    retained.append(child_parts)  # Listed before the move, so the revert can never miss a payload.
                    try:
                        checked_rename(curr_old_fd, name, dst_pfd, name, noreplace=True)
                    except OSError as exc:
                        # A stale lookup can show either end wrongly, so the directory listing has to agree too.
                        ident = (st.st_dev, st.st_ino)
                        if lookup_id(curr_old_fd, name) == ident and lookup_id(dst_pfd, name) != ident and name in os.listdir(curr_old_fd):
                            retained.pop()  # It certainly never moved.
                        if exc.errno == errno.EEXIST:
                            raise OSError(errno.EEXIST, f"Conflicting snapshot payload at {child_full}", child_full)
                        if exc.errno in (errno.EBUSY, errno.EXDEV):
                            raise OSError(exc.errno, f"Refusing to move mount point or cross-filesystem payload at {child_full}", child_full)
                        raise
                finally:
                    os.close(dst_pfd)
                if not mid_retain_fired and fault_hook is not None:
                    mid_retain_fired = True
                    fault_hook("mid_retain")
            elif is_dir:
                if st.st_dev != old_root_dev:
                    raise OSError(errno.EXDEV, f"Refusing to cross filesystem boundary during retain: {child_full}", child_full)
                if retain_swap_hook is not None:
                    retain_swap_hook("src", curr_old_fd, name, child_parts)
                sub_old_fd = os.open(name, DIR_FLAGS, dir_fd=curr_old_fd)
                try:
                    walk(sub_old_fd, child_parts, depth + 1)
                finally:
                    os.close(sub_old_fd)

    try:
        walk(old_root_fd, (), 0)
        for _, created_fd, old_st in reversed(created_parents):
            if euid == 0:
                os.fchown(created_fd, old_st.st_uid, old_st.st_gid)
            os.fchmod(created_fd, stat.S_IMODE(old_st.st_mode))
            os.utime(created_fd, ns=(old_st.st_atime_ns, old_st.st_mtime_ns))
        return True, None, []
    except OSError as retain_exc:
        if fault_hook is not None:
            fault_hook("before_revert")
        revert_errors, reverted_count = [], 0
        for child_parts in reversed(retained):
            rel_str = "/".join(child_parts)
            full_dst = f"{root_label}/{rel_str}"
            dst_pfd = old_pfd = None
            try:
                if revert_fail_rel and rel_str == revert_fail_rel:
                    raise OSError(errno.EIO, "Injected retain revert failure", full_dst)
                dst_pfd = open_rel_nofollow(target_root_fd, child_parts[:-1])
                old_pfd = open_rel_nofollow(old_root_fd, child_parts[:-1])
                checked_rename(dst_pfd, child_parts[-1], old_pfd, child_parts[-1], noreplace=True)
                reverted_count += 1
                if reverted_count == 1 and fault_hook is not None:
                    fault_hook("mid_revert")
            except OSError as rev_exc:
                revert_errors.append(f"{full_dst}: {format_exc_detail(rev_exc)}")
            finally:
                if dst_pfd is not None:
                    os.close(dst_pfd)
                if old_pfd is not None:
                    os.close(old_pfd)
        for cparts, _, _ in reversed(created_parents):
            pfd = None
            try:
                pfd = open_rel_nofollow(target_root_fd, cparts[:-1])
                os.rmdir(cparts[-1], dir_fd=pfd)
            except OSError:
                pass
            finally:
                if pfd is not None:
                    os.close(pfd)
        return False, retain_exc, revert_errors
    finally:
        for _, created_fd, _ in created_parents:
            with contextlib.suppress(OSError):
                os.close(created_fd)


def parse_abs_path(path, allow_protected=False):
    norm = path.rstrip("/") or "/"
    if not norm.startswith("/") or "\x00" in norm or "\n" in norm or "//" in norm or (not allow_protected and norm in PROTECTED_EXACT):
        fail(f"Unsafe path: {path!r}")
    parts = norm.split("/")[1:]
    if not parts or any(seg in ("", ".", "..") for seg in parts):
        fail(f"Unsafe path: {path!r}")
    return norm, tuple(parts[:-1]), parts[-1]


def check_in_fixture(norm_path):
    test_fixture = os.environ.get("TEST_ROOT") or os.environ.get("AF_FIXTURE_ROOT") or ""
    if os.geteuid() != 0 and test_fixture:
        fixture_real = os.path.realpath(test_fixture)
        path_real = os.path.realpath(norm_path) if os.path.exists(norm_path) else ""
        if path_real == fixture_real or path_real.startswith(fixture_real.rstrip("/") + "/"):
            return True, fixture_real, path_real
    return False, "", ""


def run_warn_leftovers(target_path_arg):
    target_norm, t_parent_parts, t_name = parse_abs_path(target_path_arg, allow_protected=True)
    with contextlib.suppress(OSError):
        pfd = open_parent_nofollow(t_parent_parts, create=False)
        if pfd is not None:
            try:
                warn_leftover_recovery_stages(pfd, t_name, "/" + "/".join(t_parent_parts) if t_parent_parts else "/", target_norm, os.geteuid())
            finally:
                os.close(pfd)


def run_precheck(target_root_arg, dest_root_arg):
    target_root, t_parent_parts, t_name = parse_abs_path(target_root_arg, allow_protected=True)
    dest_root = dest_root_arg.rstrip("/") or "/"
    base_prefix_bytes = max(len(os.fsencode(target_root)), len(os.fsencode(dest_root)))
    path_too_long = None

    def walk_depth(dir_fd, rel_path="", depth=0, rel_bytes=0):
        nonlocal path_too_long
        if depth > MAX_RESTORE_WALK_DEPTH:
            raise OSError(errno.ELOOP, f"Directory nesting exceeds maximum depth ({MAX_RESTORE_WALK_DEPTH}); the update was not started; remove or flatten this directory, then retry", format_depth_path(target_root, rel_path, depth))
        for child in os.listdir(dir_fd):
            try:
                st = os.lstat(child, dir_fd=dir_fd)
            except FileNotFoundError:
                continue
            child_rel = f"{rel_path}/{child}" if rel_path else child
            child_rel_bytes = rel_bytes + 1 + len(os.fsencode(child))
            if path_too_long is None and (base_prefix_bytes + child_rel_bytes) >= PATH_MAX_BYTES:
                path_too_long = (child_rel, depth + 1, base_prefix_bytes + child_rel_bytes)
            if not stat.S_ISDIR(st.st_mode):
                continue
            if depth + 1 > MAX_RESTORE_WALK_DEPTH:
                raise OSError(errno.ELOOP, f"Directory nesting exceeds maximum depth ({MAX_RESTORE_WALK_DEPTH}); the update was not started; remove or flatten this directory, then retry", format_depth_path(target_root, child_rel, depth + 1))
            sub_fd = os.open(child, DIR_FLAGS, dir_fd=dir_fd)
            try:
                walk_depth(sub_fd, child_rel, depth + 1, child_rel_bytes)
            finally:
                os.close(sub_fd)

    try:
        run_warn_leftovers(target_root)
        root_fd = os.open(target_root, DIR_FLAGS)
        try:
            walk_depth(root_fd, "", 0, 0)
        finally:
            os.close(root_fd)
        if path_too_long is not None:
            rel_p, lvl, plen = path_too_long
            raise OSError(errno.ENAMETOOLONG, f"The longest path to copy, in the app or in its backup, is {plen} bytes; PATH_MAX allows at most {PATH_MAX_BYTES - 1}; the update was not started; remove or flatten this directory, then retry", format_depth_path(target_root, rel_p, lvl))
    except OSError as exc:
        fail(f"Snapshot capture of {target_root} failed: {format_exc_detail(exc)}")


def run_copy(filter_name, src_root_arg, dst_root_arg):
    if filter_name not in VALID_FILTERS:
        fail(f"Unsupported state snapshot filter: {filter_name!r}")
    src_norm, src_parent_parts, src_name = parse_abs_path(src_root_arg, allow_protected=True)
    dst_norm, dst_parent_parts, dst_name = parse_abs_path(dst_root_arg, allow_protected=True)
    euid = os.geteuid()
    in_fixture, _, _ = check_in_fixture(src_norm)
    copy_swap_rel = os.environ.get("AF_TEST_COPY_SWAP_DIR_REL", "") if in_fixture else ""
    copy_swap_target = os.environ.get("AF_TEST_COPY_SWAP_SYMLINK", "") if in_fixture else ""
    copy_swap_done = False

    def copy_swap_hook(parent_fd, entry_name, rel_parts):
        nonlocal copy_swap_done
        if not copy_swap_done and copy_swap_rel and copy_swap_target and "/".join(rel_parts) == copy_swap_rel:
            copy_swap_done = True
            os.rename(entry_name, entry_name + ".af-hijacked", src_dir_fd=parent_fd, dst_dir_fd=parent_fd)
            os.symlink(copy_swap_target, entry_name, dir_fd=parent_fd)

    src_parent_fd = dst_parent_fd = None
    try:
        src_parent_fd = open_parent_nofollow(src_parent_parts, create=False)
        if src_parent_fd is None:
            raise OSError(errno.ENOENT, "Snapshot source parent directory does not exist", src_norm)
        warn_leftover_recovery_stages(src_parent_fd, src_name, "/" + "/".join(src_parent_parts) if src_parent_parts else "/", src_norm, euid)
        if not stat.S_ISDIR(os.lstat(src_name, dir_fd=src_parent_fd).st_mode):
            raise OSError(errno.ENOTDIR, "Snapshot source is not a directory", src_norm)
        dst_parent_fd = open_parent_nofollow(dst_parent_parts, create=False)
        if dst_parent_fd is None:
            raise OSError(errno.ENOENT, "Snapshot backup parent directory does not exist", dst_norm)
        try:
            copy_entry_at(src_parent_fd, src_name, dst_parent_fd, dst_name, euid, None, "", {}, depth=0, root_label=src_norm, filter_name=filter_name, rel_parts=(), skip_af_backup=True, depth_guidance="the update was not started; remove or flatten this directory, then retry", copy_swap_hook=copy_swap_hook if copy_swap_rel else None)
        except BaseException:
            with contextlib.suppress(OSError):
                rmtree_at(dst_parent_fd, dst_name, root_label=dst_norm)
            raise
    except OSError as exc:
        fail(f"Snapshot capture of {src_norm} failed: {format_exc_detail(exc)}")
    finally:
        if dst_parent_fd is not None:
            os.close(dst_parent_fd)
        if src_parent_fd is not None:
            os.close(src_parent_fd)


def run_restore(backup_src, target_dst):
    norm_target, parent_parts, target_name = parse_abs_path(target_dst, allow_protected=False)
    norm_parent = "/" + "/".join(parent_parts) if parent_parts else "/"
    euid = os.geteuid()

    # Test-only deterministic seams (disabled for root and outside TEST_ROOT/AF_FIXTURE_ROOT).
    in_fixture, fixture_real, parent_real = check_in_fixture(norm_parent)
    env = os.environ if in_fixture else {}
    test_swap_target = env.get("AF_TEST_RESTORE_SWAP_STAGE_SYMLINK", "")
    test_swap_at = env.get("AF_TEST_RESTORE_SWAP_STAGE_AT") or "after_mkdir"
    test_parent_swap_target = env.get("AF_TEST_RESTORE_SWAP_PARENT_SYMLINK", "") if parent_real != fixture_real else ""
    test_block_swap_in = bool(env.get("AF_TEST_RESTORE_BLOCK_SWAP_IN"))
    test_stage_verify_fail = bool(env.get("AF_TEST_RESTORE_STAGE_VERIFY_FAIL"))
    test_stage_open_fail = bool(env.get("AF_TEST_RESTORE_STAGE_OPEN_FAIL"))
    test_race_deep_previous = bool(env.get("AF_TEST_RESTORE_RACE_DEEP_PREVIOUS"))
    test_retain_swap_rel = env.get("AF_TEST_RETAIN_SWAP_DIR_REL", "") if env.get("AF_TEST_RETAIN_SWAP_SYMLINK") else ""
    test_retain_swap_target = env.get("AF_TEST_RETAIN_SWAP_SYMLINK", "")
    test_retain_swap_side = env.get("AF_TEST_RETAIN_SWAP_SIDE") or "dst"
    test_retain_block_revert = env.get("AF_TEST_RETAIN_BLOCK_REVERT", "")
    test_retain_revert_fail = env.get("AF_TEST_RETAIN_REVERT_FAIL", "")
    test_retain_swap_target_before_revert = bool(env.get("AF_TEST_RETAIN_SWAP_TARGET_BEFORE_REVERT"))
    test_signal_spec = env.get("AF_TEST_RESTORE_SIGNAL_AT", "")
    test_raise_at = env.get("AF_TEST_RESTORE_RAISE_AT", "")
    test_pause_spec = env.get("AF_TEST_RESTORE_PAUSE_AT", "")
    test_rename_fault = env.get("AF_TEST_RENAME_ERROR_AFTER", "").split(":")  # <destination name>:<errno name>[:src|dst|src+dst], naming the lookups that stay stale
    if len(test_rename_fault) > 1:
        TEST_RENAME_FAULTS[test_rename_fault[0]] = (getattr(errno, test_rename_fault[1]), "".join(test_rename_fault[2:]))
    test_swap_done = test_retain_swap_done = False
    fired_points = set()

    def trigger_point(point):
        if point in fired_points:
            return
        if test_pause_spec:
            p_parts = test_pause_spec.split(":", 2)
            if len(p_parts) == 3 and p_parts[0] == point:
                fired_points.add(point)
                with open(p_parts[1], "w", encoding="utf-8") as fh:
                    fh.write(f"{os.getpid()}\n")
                deadline = time.monotonic() + (int(p_parts[2]) / 1000.0)
                while time.monotonic() < deadline:
                    time.sleep(min(0.02, max(0.0, deadline - time.monotonic())))
        if test_signal_spec and ":" in test_signal_spec:
            sig_point, sig_name = test_signal_spec.split(":", 1)
            if sig_point == point:
                fired_points.add(point)
                os.kill(os.getpid(), getattr(signal, f"SIG{sig_name.upper()}"))
        if test_raise_at == point:
            fired_points.add(point)
            raise RuntimeError(f"Injected failure at {point}")

    has_fault_hook = bool(test_signal_spec or test_raise_at or test_pause_spec)

    def maybe_trigger_test_swap(stage, parent_fd, stage_name):
        nonlocal test_swap_done
        if not test_swap_done and test_swap_target and test_swap_at == stage:
            test_swap_done = True
            os.rename(stage_name, stage_name + ".hijacked", src_dir_fd=parent_fd, dst_dir_fd=parent_fd)
            os.symlink(test_swap_target, stage_name, dir_fd=parent_fd)

    def retain_swap_hook(side, dir_fd, entry_name, rel_parts):
        nonlocal test_retain_swap_done
        if not test_retain_swap_done and test_retain_swap_rel and side == test_retain_swap_side and "/".join(rel_parts) == test_retain_swap_rel:
            test_retain_swap_done = True
            with contextlib.suppress(FileNotFoundError):
                os.rename(entry_name, entry_name + ".af-hijacked", src_dir_fd=dir_fd, dst_dir_fd=dir_fd)
            os.symlink(test_retain_swap_target, entry_name, dir_fd=dir_fd)

    backup_exists, src_parent_fd, src_name, src_st, filter_name = False, None, "", None, ""
    if backup_src:
        src_norm = backup_src.rstrip("/")
        if not src_norm:
            fail("Refusing root directory as backup source")
        src_parent, src_name = os.path.split(src_norm)
        src_parent = src_parent or "."
        try:
            src_parent_fd = os.open(src_parent, os.O_RDONLY | O_DIRECTORY | O_CLOEXEC)
            src_st = os.lstat(src_name, dir_fd=src_parent_fd)
            backup_exists = True
        except (FileNotFoundError, NotADirectoryError):
            if src_parent_fd is not None:
                os.close(src_parent_fd)
                src_parent_fd = None
        except OSError as exc:
            if src_parent_fd is not None:
                os.close(src_parent_fd)
            fail(f"Cannot inspect backup source {backup_src}: {exc.strerror or exc}")

    try:
        if backup_exists:
            marker_name = f"{src_name}.af-filtered"
            try:
                mfd = os.open(marker_name, os.O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC, dir_fd=src_parent_fd)
            except FileNotFoundError:
                mfd = None
            except OSError as exc:
                fail(f"Refusing invalid filter marker {backup_src}.af-filtered: {exc.strerror or exc}")
            if mfd is not None:
                try:
                    if not stat.S_ISREG(os.fstat(mfd).st_mode):
                        fail(f"Refusing non-regular filter marker {backup_src}.af-filtered")
                    raw_marker = os.read(mfd, 128)
                finally:
                    os.close(mfd)
                try:
                    parsed_filter = raw_marker.decode("utf-8").strip()
                except UnicodeDecodeError:
                    fail(f"Invalid UTF-8 in filter marker {backup_src}.af-filtered")
                if parsed_filter not in VALID_FILTERS:
                    fail(f"Unsupported filter {parsed_filter!r} in {backup_src}.af-filtered")
                filter_name = parsed_filter

        if test_parent_swap_target:
            os.rename(norm_parent, norm_parent + ".af-parent-hijacked")
            os.symlink(test_parent_swap_target, norm_parent)
        parent_fd = open_parent_nofollow(parent_parts, create=backup_exists)
        if parent_fd is None:
            raise SystemExit(0)
        try:
            warn_leftover_recovery_stages(parent_fd, target_name, norm_parent, norm_target, euid)
            parent_st = os.fstat(parent_fd)
            if not backup_exists:
                try:
                    target_st = os.lstat(target_name, dir_fd=parent_fd)
                except FileNotFoundError:
                    raise SystemExit(0)
                if not stat.S_ISDIR(target_st.st_mode):
                    os.unlink(target_name, dir_fd=parent_fd)
                    fsync_dir(parent_fd)
                    raise SystemExit(0)
                if target_st.st_dev != parent_st.st_dev or path_is_or_contains_mountpoint(norm_target):
                    fail(f"Refusing recursive removal of a mount point: {norm_target}")
                check_depth_at(parent_fd, target_name, root_label=norm_target)
                stage_name, stage_fd, stage_st = create_stage_dir(parent_fd, target_name, euid, force_open_fail=test_stage_open_fail)
                swapped_in = False
                try:
                    maybe_trigger_test_swap("after_mkdir", parent_fd, stage_name)
                    with contextlib.suppress(FileNotFoundError):
                        os.rename(target_name, "remove", src_dir_fd=parent_fd, dst_dir_fd=stage_fd)
                    swapped_in = True
                    fsync_dir(parent_fd)
                    try:
                        rmtree_at(stage_fd, "remove", root_dev=target_st.st_dev, root_label=norm_target)
                        cleanup_stage_dir(parent_fd, stage_name, stage_fd, stage_st, warn_if_tampered=True, root_label=norm_target)
                    except OSError as cleanup_exc:
                        warn(f"Removal of {norm_target} completed, but cleanup of {norm_parent}/{stage_name} failed ({format_exc_detail(cleanup_exc)}); remove {norm_parent}/{stage_name} manually")
                except BaseException:
                    if not swapped_in:
                        with contextlib.suppress(OSError):
                            cleanup_stage_dir(parent_fd, stage_name, stage_fd, stage_st)
                    raise
                finally:
                    os.close(stage_fd)
                raise SystemExit(0)

            stage_name, stage_fd, stage_st = create_stage_dir(parent_fd, target_name, euid, force_verify_fail=test_stage_verify_fail, force_open_fail=test_stage_open_fail)
            stage_full_path = f"{norm_parent}/{stage_name}"
            keep_stage_for_recovery = swapped_in = live_in_stage = False
            old_sigmask = None

            def restore_sigmask():
                nonlocal old_sigmask
                if old_sigmask is not None:
                    mask, old_sigmask = old_sigmask, None
                    signal.pthread_sigmask(signal.SIG_SETMASK, mask)

            try:
                maybe_trigger_test_swap("after_mkdir", parent_fd, stage_name)
                copy_entry_at(src_parent_fd, src_name, stage_fd, "restored", euid, None, "", {}, root_label=backup_src)
                maybe_trigger_test_swap("after_copy", parent_fd, stage_name)
                try:
                    os.lstat("restored", dir_fd=stage_fd)
                except FileNotFoundError:
                    if not stat.S_ISCHR(src_st.st_mode) and not stat.S_ISBLK(src_st.st_mode):
                        fail(f"Restore of {norm_target} failed: the copy of {backup_src} is missing; the target was not changed")
                    cleanup_stage_dir(parent_fd, stage_name, stage_fd, stage_st, warn_if_tampered=True)
                    raise SystemExit(0)  # A skipped device node; copy_entry_at has warned about it.

                src_is_dir = stat.S_ISDIR(src_st.st_mode)
                try:
                    existing_st = os.lstat(target_name, dir_fd=parent_fd)
                except FileNotFoundError:
                    existing_st = None
                target_is_dir = existing_st is not None and stat.S_ISDIR(existing_st.st_mode)

                if not src_is_dir and not target_is_dir:
                    checked_rename(stage_fd, "restored", parent_fd, target_name)
                    swapped_in = True
                else:
                    if target_is_dir:
                        check_depth_at(parent_fd, target_name, root_label=norm_target, filter_name=filter_name)
                    may_retain = bool(filter_name and src_is_dir)
                    restored_fd = restored_st = prev_fd = None
                    try:
                        if may_retain:
                            restored_fd = os.open("restored", DIR_FLAGS, dir_fd=stage_fd)
                            restored_st = os.fstat(restored_fd)
                        # Block termination signals and write recovery note before moving live data into stage.
                        old_sigmask = signal.pthread_sigmask(signal.SIG_BLOCK, CRIT_SIGS)
                        write_recovery_note(stage_fd, norm_target, backup_src, stage_full_path)
                        live_in_stage = True
                        had_previous = False
                        try:
                            checked_rename(parent_fd, target_name, stage_fd, "previous")
                            had_previous = True
                            trigger_point("after_previous")
                        except OSError as exc:
                            # Keep the stage unless the live tree certainly never moved (e.g. EBUSY when the target is a mount point).
                            now_id = lookup_id(parent_fd, target_name)
                            moved = set(os.listdir(stage_fd)) - {"restored", "RECOVERY"}
                            if moved or now_id == "unknown" or (now_id is None and existing_st is not None):
                                raise
                            if not isinstance(exc, FileNotFoundError):
                                remove_recovery_note(stage_fd)
                                live_in_stage = False
                                raise
                        need_retain = had_previous and may_retain and stat.S_ISDIR(os.lstat("previous", dir_fd=stage_fd).st_mode)
                        if need_retain:
                            prev_fd = os.open("previous", DIR_FLAGS, dir_fd=stage_fd)
                        if had_previous and test_race_deep_previous:
                            cur_fd = os.open("previous", DIR_FLAGS, dir_fd=stage_fd)
                            try:
                                for seg in ("raced",) + ("d",) * min(MAX_RESTORE_WALK_DEPTH, 5000):
                                    os.mkdir(seg, 0o755, dir_fd=cur_fd)
                                    nxt_fd = os.open(seg, DIR_FLAGS, dir_fd=cur_fd)
                                    os.close(cur_fd)
                                    cur_fd = nxt_fd
                            finally:
                                os.close(cur_fd)
                        maybe_trigger_test_swap("after_previous", parent_fd, stage_name)
                        if test_block_swap_in:
                            plant_blocker_dir(parent_fd, target_name)
                        try:
                            checked_rename(stage_fd, "restored", parent_fd, target_name)
                        except OSError:
                            if had_previous:
                                try:
                                    checked_rename(stage_fd, "previous", parent_fd, target_name)
                                except OSError:
                                    keep_stage_for_recovery = True
                                    with contextlib.suppress(OSError):
                                        rmtree_at(stage_fd, "restored")
                                    warn(f"Live data retained for manual recovery in {stage_full_path}/previous; backup remains at {backup_src}")
                                    raise SystemExit(1)
                            remove_recovery_note(stage_fd)
                            live_in_stage = False
                            restore_sigmask()
                            raise
                        trigger_point("after_swap")

                        if need_retain:
                            ok, retain_exc, revert_errors = retain_exclusions_fd(
                                prev_fd, restored_fd, filter_name, euid, norm_target,
                                retain_swap_hook=retain_swap_hook if test_retain_swap_rel else None,
                                fault_hook=trigger_point if has_fault_hook else None,
                                revert_fail_rel=test_retain_revert_fail,
                            )
                            os.close(prev_fd)
                            prev_fd = None
                            os.close(restored_fd)
                            restored_fd = None
                            if not ok:
                                if revert_errors:
                                    keep_stage_for_recovery = True
                                    warn(
                                        f"Failed to move retained payloads back ({'; '.join(revert_errors)}); "
                                        f"they remain under {norm_target}, which now holds the restored snapshot; "
                                        f"the pre-restore tree, including payloads already moved back, is at {stage_full_path}/previous; "
                                        f"backup remains at {backup_src}"
                                    )
                                    raise SystemExit(1)
                                try:
                                    if test_retain_swap_target_before_revert:
                                        os.rename(target_name, target_name + ".af-hijacked", src_dir_fd=parent_fd, dst_dir_fd=parent_fd)
                                        os.mkdir(target_name, 0o700, dir_fd=parent_fd)
                                    cur_target_st = os.lstat(target_name, dir_fd=parent_fd)
                                    if (cur_target_st.st_dev, cur_target_st.st_ino) != (restored_st.st_dev, restored_st.st_ino):
                                        raise OSError(errno.EPERM, "Target changed identity before revert", target_name)
                                    checked_rename(parent_fd, target_name, stage_fd, "failed-restored", noreplace=True)
                                    if test_retain_block_revert:
                                        plant_blocker_dir(parent_fd, target_name, empty=(test_retain_block_revert == "empty"))
                                    checked_rename(stage_fd, "previous", parent_fd, target_name, noreplace=True)
                                except OSError:
                                    keep_stage_for_recovery = True
                                    warn(f"Live data retained for manual recovery in {stage_full_path}/previous (target: {norm_target}); backup remains at {backup_src}")
                                    raise SystemExit(1)
                                fsync_dir(parent_fd)
                                remove_recovery_note(stage_fd)
                                live_in_stage = False
                                restore_sigmask()
                                with contextlib.suppress(OSError):
                                    cleanup_stage_dir(parent_fd, stage_name, stage_fd, stage_st, warn_if_tampered=True, root_label=norm_target)
                                fail(f"Restore of {norm_target} failed while retaining excluded payloads: {format_exc_detail(retain_exc)}")
                        fsync_dir(parent_fd)
                        remove_recovery_note(stage_fd)
                        live_in_stage = False
                        swapped_in = True
                        restore_sigmask()
                    finally:
                        if prev_fd is not None:
                            os.close(prev_fd)
                        if restored_fd is not None:
                            os.close(restored_fd)

                fsync_dir(parent_fd)
                trigger_point("in_cleanup")
                try:
                    cleanup_stage_dir(parent_fd, stage_name, stage_fd, stage_st, warn_if_tampered=True, root_label=norm_target)
                except OSError as cleanup_exc:
                    warn(f"Restore of {norm_target} completed, but cleanup of {stage_full_path} failed ({format_exc_detail(cleanup_exc)}); remove {stage_full_path} manually")
            except BaseException as exc:
                if live_in_stage:
                    if not keep_stage_for_recovery:
                        warn(f"Restore of {norm_target} interrupted while live data may still be in {stage_full_path}/previous ({format_exc_detail(exc)}); inspect both {norm_target} and {stage_full_path}/previous; backup remains at {backup_src}")
                elif not keep_stage_for_recovery and not swapped_in:
                    with contextlib.suppress(OSError):
                        cleanup_stage_dir(parent_fd, stage_name, stage_fd, stage_st)
                raise
            finally:
                restore_sigmask()
                os.close(stage_fd)
        finally:
            os.close(parent_fd)
    except OSError as exc:
        fail(f"Restore of {norm_target} failed: {format_exc_detail(exc)}")
    finally:
        if src_parent_fd is not None:
            os.close(src_parent_fd)


if len(sys.argv) < 2:
    fail("Missing state snapshot operation mode")
op_mode = sys.argv[1]
if op_mode == "copy" and len(sys.argv) == 5:
    run_copy(sys.argv[2], sys.argv[3], sys.argv[4])
elif op_mode == "restore" and len(sys.argv) == 4:
    run_restore(sys.argv[2], sys.argv[3])
elif op_mode == "precheck" and len(sys.argv) == 4:
    run_precheck(sys.argv[2], sys.argv[3])
elif op_mode == "warn-leftovers" and len(sys.argv) == 3:
    run_warn_leftovers(sys.argv[2])
else:
    fail(f"Invalid filtered snapshot mode or arguments: {op_mode!r}")
PYEOF
}

safe_restore_path_from_backup() {
    local backup_src="$1" target_dst="$2" parent_dir
    [[ "$target_dst" == /* && "$target_dst" != *'/../'* && "$target_dst" != */.. && "$target_dst" != *'/./'* && "$target_dst" != */. && "$target_dst" != *'//'* ]] || return 1
    case "${target_dst%/}" in
        ""|/|/etc|/opt|/srv|/var|/var/lib|/var/www|/home|/usr|/data) return 1 ;;
    esac
    parent_dir="$(dirname "${target_dst%/}")"
    validate_config_paths "$parent_dir/.af-restore-check" || return 1
    local _af_old_int _af_old_term _af_old_hup _af_ign="trap -- '' " _af_restore_sig="" _af_rc=0
    # In a subshell that has not set its own traps, trap -p lists the parent's, and those get installed below.
    _af_old_int="$(trap -p INT)"
    _af_old_term="$(trap -p TERM)"
    _af_old_hup="$(trap -p HUP)"
    [[ "$_af_old_int" == "${_af_ign}"* ]] || trap '_af_restore_sig=INT' INT
    [[ "$_af_old_term" == "${_af_ign}"* ]] || trap '_af_restore_sig=TERM' TERM
    [[ "$_af_old_hup" == "${_af_ign}"* ]] || trap '_af_restore_sig=HUP' HUP
    af_filtered_state_snapshot_op restore "$backup_src" "${target_dst%/}" || _af_rc=$?
    if [[ -n "$_af_old_int" ]]; then eval "$_af_old_int"; else trap - INT; fi
    if [[ -n "$_af_old_term" ]]; then eval "$_af_old_term"; else trap - TERM; fi
    if [[ -n "$_af_old_hup" ]]; then eval "$_af_old_hup"; else trap - HUP; fi
    if [[ -n "$_af_restore_sig" ]]; then
        kill -s "$_af_restore_sig" "$BASHPID"
    fi
    return "$_af_rc"
}
