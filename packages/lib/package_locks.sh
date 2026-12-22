# AetherFlow shared helpers: root-only per-package flock files under /run/aetherflow/locks.
# Sourced by packages/common.sh; do not execute directly.

# Prepare a root-only per-package lock file under /run/aetherflow/locks and open
# it on a caller-chosen file descriptor (default fd 9) without touching /run/lock.
af_open_package_lock() {
    local app_name="${1:-}"
    local fd_num="${2:-9}"
    local _err_fn=""
    if declare -F print_error >/dev/null 2>&1; then
        _err_fn="print_error"
    fi
    if [[ ! "$app_name" =~ ^[a-zA-Z0-9][a-zA-Z0-9_-]*$ ]]; then
        if [[ -n "$_err_fn" ]]; then
            print_error "Refusing unsafe package lock name: ${app_name:-<empty>}"
        else
            printf 'ERROR: Refusing unsafe package lock name: %s\n' "${app_name:-<empty>}" >&2
        fi
        return 1
    fi
    if [[ ! "$fd_num" =~ ^[1-9][0-9]{0,2}$ ]] || (( fd_num < 3 || fd_num > 255 )); then
        if [[ -n "$_err_fn" ]]; then
            print_error "Refusing unsafe package lock file descriptor: ${fd_num:-<empty>}"
        else
            printf 'ERROR: Refusing unsafe package lock file descriptor: %s\n' "${fd_num:-<empty>}" >&2
        fi
        return 1
    fi

    local run_dir="/run/aetherflow"
    # Split literal intentionally prevents test path-rebasers from rewriting the
    # comparison target so AETHERFLOW_FS_ROOT is not double-prefixed in sandboxes.
    if [[ "$run_dir" == "/""run/aetherflow" ]]; then
        local fs_root="${AETHERFLOW_FS_ROOT:-${AETHERFLOW_INSTALL_ROOT:-}}"
        if [[ -n "$fs_root" && "$fs_root" != "/" ]]; then
            run_dir="${fs_root%/}${run_dir}"
        fi
    fi
    local lock_dir="${run_dir}/locks"
    local lock_file="${lock_dir}/aetherflow-${app_name}.lock"

    local prep_err=""
    if ! prep_err="$(python3 -I - "$run_dir" "$lock_dir" "$lock_file" 2>&1 <<'PYPKGLOCK'
import errno, grp, os, pathlib, stat, sys

os.umask(0o077)

run_dir = pathlib.PurePosixPath(sys.argv[1])
lock_dir = pathlib.PurePosixPath(sys.argv[2])
lock_file = pathlib.PurePosixPath(sys.argv[3])

if not run_dir.is_absolute() or ".." in run_dir.parts or len(run_dir.parts) < 3:
    raise SystemExit(f"Refusing invalid package lock parent directory: {run_dir}")
if lock_dir.parent != run_dir or lock_file.parent != lock_dir:
    raise SystemExit(f"Refusing mismatched package lock paths: {lock_file}")

is_root = os.geteuid() == 0
expected_uid = 0 if is_root else os.geteuid()
expected_gid = 0 if is_root else os.getegid()
if not is_root:
    override_uid = os.environ.get("AF_TEST_LOCK_EXPECTED_UID", "").strip()
    override_gid = os.environ.get("AF_TEST_LOCK_EXPECTED_GID", "").strip()
    if override_uid:
        expected_uid = int(override_uid)
    if override_gid:
        expected_gid = int(override_gid)

def resolve_run_dir_gid() -> int:
    if not is_root:
        return os.getegid()
    try:
        return grp.getgrnam("aetherflow").gr_gid
    except KeyError:
        return 0

O_DIRECTORY = getattr(os, "O_DIRECTORY", 0)
O_NOFOLLOW = getattr(os, "O_NOFOLLOW", 0)
O_CLOEXEC = getattr(os, "O_CLOEXEC", 0)
O_NONBLOCK = getattr(os, "O_NONBLOCK", 0)

def open_ancestors_nofollow(path: pathlib.PurePosixPath, *, create_leaf_parent_if_missing: bool = False) -> int:
    dfd = os.open("/", os.O_RDONLY | O_DIRECTORY | O_CLOEXEC)
    try:
        parts = path.parts[1:]
        for idx, comp in enumerate(parts):
            is_last = idx == len(parts) - 1
            try:
                nxt = os.open(comp, os.O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC, dir_fd=dfd)
            except FileNotFoundError:
                if create_leaf_parent_if_missing and is_last:
                    created_parent = False
                    try:
                        os.mkdir(comp, 0o755, dir_fd=dfd)
                        created_parent = True
                    except FileExistsError:
                        pass
                    except OSError as exc:
                        raise SystemExit(f"Failed to create lock directory {path}: {exc.strerror}")
                    try:
                        nxt = os.open(comp, os.O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC, dir_fd=dfd)
                    except OSError as exc:
                        if exc.errno in (errno.ELOOP, errno.ENOTDIR):
                            raise SystemExit(f"Refusing symlink or non-directory component {comp!r} in {path}")
                        raise SystemExit(f"Failed to open directory component {comp!r} in {path}: {exc.strerror}")
                    if created_parent:
                        try:
                            if is_root:
                                os.fchown(nxt, 0, 0)
                            os.fchmod(nxt, 0o755)
                        except OSError as exc:
                            os.close(nxt)
                            raise SystemExit(f"Failed to configure lock directory {path}: {exc.strerror}")
                        except BaseException:
                            os.close(nxt)
                            raise
                else:
                    raise SystemExit(f"Missing directory component {comp!r} while preparing {path}")
            except OSError as exc:
                if exc.errno in (errno.ELOOP, errno.ENOTDIR):
                    raise SystemExit(f"Refusing symlink or non-directory component {comp!r} in {path}")
                raise SystemExit(f"Failed to open directory component {comp!r} in {path}: {exc.strerror}")
            os.close(dfd)
            dfd = nxt
        return dfd
    except BaseException:
        os.close(dfd)
        raise

def open_or_create_dir(parent_fd: int, name: str, full_path: pathlib.PurePosixPath, create_mode: int, create_gid=0):
    # create_gid may be a callable; it is resolved only when the directory is actually created.
    created = False
    try:
        dfd = os.open(name, os.O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC, dir_fd=parent_fd)
    except FileNotFoundError:
        try:
            os.mkdir(name, create_mode, dir_fd=parent_fd)
            created = True
        except FileExistsError:
            pass
        except OSError as exc:
            raise SystemExit(f"Failed to create lock directory {full_path}: {exc.strerror}")
        try:
            dfd = os.open(name, os.O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC, dir_fd=parent_fd)
        except OSError as exc:
            if exc.errno in (errno.ELOOP, errno.ENOTDIR):
                raise SystemExit(f"Refusing symlink or non-directory lock path: {full_path}")
            raise SystemExit(f"Failed to open lock directory {full_path}: {exc.strerror}")
        if created:
            try:
                if is_root:
                    os.fchown(dfd, 0, create_gid() if callable(create_gid) else create_gid)
                os.fchmod(dfd, create_mode)
            except OSError as exc:
                os.close(dfd)
                raise SystemExit(f"Failed to configure lock directory {full_path}: {exc.strerror}")
            except BaseException:
                os.close(dfd)
                raise
    except OSError as exc:
        if exc.errno in (errno.ELOOP, errno.ENOTDIR):
            raise SystemExit(f"Refusing symlink or non-directory lock path: {full_path}")
        raise SystemExit(f"Failed to open lock directory {full_path}: {exc.strerror}")
    return dfd, created

run_parent_fd = open_ancestors_nofollow(run_dir.parent, create_leaf_parent_if_missing=True)
try:
    # Split literal intentionally prevents test path-rebasers from rewriting the
    # comparison target so only the real host /run parent directory is audited.
    if is_root and str(run_dir) == "/" + "run/aetherflow":
        pst = os.fstat(run_parent_fd)
        if pst.st_uid != 0 or (stat.S_IMODE(pst.st_mode) & 0o022) != 0:
            raise SystemExit(
                f"Refusing unsafe {run_dir.parent} directory (uid={pst.st_uid}, mode={stat.S_IMODE(pst.st_mode):04o})"
            )

    # Preserve existing /run/aetherflow ownership and mode (e.g. 0750 root:aetherflow from af-runner);
    # when creating it before af-runner starts, match root:aetherflow 0750 if the group exists.
    run_fd, _ = open_or_create_dir(run_parent_fd, run_dir.name, run_dir, 0o750, resolve_run_dir_gid)
finally:
    os.close(run_parent_fd)

try:
    rst = os.fstat(run_fd)
    rmode = stat.S_IMODE(rst.st_mode)
    if not stat.S_ISDIR(rst.st_mode):
        raise SystemExit(f"Refusing non-directory lock parent: {run_dir}")
    if rst.st_uid != expected_uid:
        raise SystemExit(
            f"Refusing non-root owned lock parent directory {run_dir} (uid={rst.st_uid}, expected={expected_uid})"
        )
    if (rmode & 0o7022) != 0:
        raise SystemExit(
            f"Refusing group-writable, world-writable, or special-mode lock parent directory {run_dir} (mode={rmode:04o})"
        )

    lock_dir_fd, _ = open_or_create_dir(run_fd, lock_dir.name, lock_dir, 0o700, 0)
finally:
    os.close(run_fd)

try:
    lst = os.fstat(lock_dir_fd)
    lmode = stat.S_IMODE(lst.st_mode)
    if not stat.S_ISDIR(lst.st_mode):
        raise SystemExit(f"Refusing non-directory lock directory: {lock_dir}")
    if lst.st_uid != expected_uid:
        raise SystemExit(
            f"Refusing lock directory {lock_dir} not owned by root:root (uid={lst.st_uid}, gid={lst.st_gid}, expected={expected_uid}:{expected_gid})"
        )
    if lmode not in (0o700, 0o755):
        raise SystemExit(
            f"Refusing unsafe lock directory {lock_dir} mode {lmode:04o} (expected 0700 or 0755)"
        )
    if lst.st_gid != expected_gid:
        # systemd RuntimeDirectory= (aetherflow-runner, Group=aetherflow) recursively re-groups a
        # pre-existing /run/aetherflow tree, and runner-spawned scripts inherit egid=aetherflow on
        # first-use races; repair gid through the validated no-follow fd.
        try:
            os.fchown(lock_dir_fd, -1, expected_gid)
        except OSError:
            raise SystemExit(
                f"Refusing lock directory {lock_dir} not owned by root:root (uid={lst.st_uid}, gid={lst.st_gid}, expected={expected_uid}:{expected_gid})"
            )

    try:
        lfd = os.open(
            lock_file.name,
            os.O_RDWR | os.O_CREAT | os.O_EXCL | O_NOFOLLOW | O_CLOEXEC,
            0o600,
            dir_fd=lock_dir_fd,
        )
    except FileExistsError:
        try:
            rfd = os.open(lock_file.name, os.O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC, dir_fd=lock_dir_fd)
        except OSError as exc:
            if exc.errno == errno.ELOOP:
                raise SystemExit(f"Refusing symlinked package lock file: {lock_file}")
            raise SystemExit(f"Failed to inspect package lock file {lock_file}: {exc.strerror}")
        try:
            fst = os.fstat(rfd)
            fmode = stat.S_IMODE(fst.st_mode)
            if not stat.S_ISREG(fst.st_mode):
                raise SystemExit(f"Refusing non-regular package lock file: {lock_file}")
            if fst.st_nlink != 1:
                raise SystemExit(f"Refusing hardlinked package lock file: {lock_file} (nlink={fst.st_nlink})")
            if fst.st_uid != expected_uid:
                raise SystemExit(
                    f"Refusing package lock file {lock_file} not owned by root:root (uid={fst.st_uid}, gid={fst.st_gid})"
                )
            if (fmode & 0o7022) != 0:
                raise SystemExit(
                    f"Refusing group- or world-writable package lock file {lock_file} (mode={fmode:04o})"
                )
            if fst.st_gid != expected_gid:
                try:
                    os.fchown(rfd, -1, expected_gid)
                except OSError:
                    raise SystemExit(
                        f"Refusing package lock file {lock_file} not owned by root:root (uid={fst.st_uid}, gid={fst.st_gid})"
                    )
        finally:
            os.close(rfd)
    except OSError as exc:
        raise SystemExit(f"Failed to create package lock file {lock_file}: {exc.strerror}")
    else:
        try:
            if is_root:
                os.fchown(lfd, 0, 0)
            os.fchmod(lfd, 0o600)
        except OSError as exc:
            raise SystemExit(f"Failed to configure package lock file {lock_file}: {exc.strerror}")
        finally:
            os.close(lfd)
finally:
    os.close(lock_dir_fd)
PYPKGLOCK
    )"; then
        local err_msg="${prep_err:-Failed to prepare root-only package lock ${lock_file}.}"
        if [[ -n "$_err_fn" ]]; then
            print_error "$err_msg"
        else
            printf 'ERROR: %s\n' "$err_msg" >&2
        fi
        return 1
    fi

    local old_umask
    old_umask="$(umask)"
    umask 077
    local open_rc=0
    case "$fd_num" in
        9) command exec 9>>"$lock_file" || open_rc=$? ;;
        *) eval "command exec ${fd_num}>>\"\$lock_file\"" || open_rc=$? ;;
    esac
    umask "$old_umask"
    if (( open_rc != 0 )); then
        if [[ -n "$_err_fn" ]]; then
            print_error "Failed to open package lock file ${lock_file} on fd ${fd_num}."
        else
            printf 'ERROR: Failed to open package lock file %s on fd %s.\n' "$lock_file" "$fd_num" >&2
        fi
        return 1
    fi
}
