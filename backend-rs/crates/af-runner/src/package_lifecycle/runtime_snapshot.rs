use super::receipt_snapshots::{
    read_file_entry_bounded_nofollow, restore_embedded_receipts, FileSnapshot,
};
use super::recovery_storage::prepare_runtime_snapshot_backup_root;
use super::runtime_targets::{
    candidate_runtime_targets, is_protected_root, is_receipt_file_name,
    is_trusted_merged_usr_symlink, verify_no_symlink_ancestors_with_root, RuntimeTargetKind,
};
use super::snapshot_policy::{preflight_runtime_snapshot, RuntimeFilter, SnapshotBudget};
use std::collections::HashSet;
use std::ffi::{CStr, CString, OsStr, OsString};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};

/// Shared recursion depth cap across all restore/capture directory walkers.
/// Must stay in sync with `MAX_RESTORE_WALK_DEPTH` in `packages/lib/state_restore.sh`.
/// 4096 exceeds the ~2048-level PATH_MAX ceiling for normal path-based apps while still
/// stopping arbitrarily deep fd-relative directory chains.
pub(super) const MAX_RESTORE_WALK_DEPTH: usize = 4096;

/// Stack size for dedicated snapshot capture/restore worker threads (64 MiB reserved virtual
/// address space, committed lazily only as deep directory trees touch it).
const SNAPSHOT_WORKER_STACK_SIZE: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) enum DepthErrorPhase {
    Capture,
    Precheck,
    PostSwap,
}

pub(super) fn format_depth_exceeded_error(
    target_path: &Path,
    rel_path: &Path,
    depth: usize,
    phase: DepthErrorPhase,
) -> String {
    let comps: Vec<String> = rel_path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let clipped = if comps.is_empty() {
        format!("{} ({depth} levels)", target_path.display())
    } else if comps.len() <= 6 {
        format!(
            "{}/{} ({depth} levels)",
            target_path.display(),
            comps.join("/")
        )
    } else {
        let n = comps.len();
        format!(
            "{}/{}/{}/…/{}/{} ({depth} levels)",
            target_path.display(),
            comps[0],
            comps[1],
            comps[n - 2],
            comps[n - 1]
        )
    };
    let guidance = match phase {
        DepthErrorPhase::Capture => {
            "the update was not started; remove or flatten this directory, then retry"
        }
        DepthErrorPhase::Precheck => {
            "no files were changed; remove or flatten this directory, then retry"
        }
        DepthErrorPhase::PostSwap => "remove or flatten this directory before retrying",
    };
    format!(
        "Directory nesting exceeds maximum depth ({MAX_RESTORE_WALK_DEPTH}) at {clipped}; {guidance}"
    )
}

fn ensure_snapshot_nofile_budget() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let mut rl: libc::rlimit = unsafe { std::mem::zeroed() };
        if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut rl) } == 0 {
            let needed = (MAX_RESTORE_WALK_DEPTH as u64) * 3 + 256;
            if rl.rlim_cur < needed {
                let target = if rl.rlim_max == libc::RLIM_INFINITY {
                    needed.max(65536)
                } else {
                    rl.rlim_max.min(65536).max(rl.rlim_cur)
                };
                if target > rl.rlim_cur {
                    rl.rlim_cur = target;
                    let _ = unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &rl) };
                }
            }
        }
    });
}

pub(super) fn clip_path_for_error(path: &Path) -> String {
    if path.as_os_str().len() <= 300 {
        return path.display().to_string();
    }
    let has_root = path.has_root();
    let comps: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => {
                let text = s.to_string_lossy();
                if text.len() > 48 {
                    let head: String = text.chars().take(20).collect();
                    let tail: String = text
                        .chars()
                        .rev()
                        .take(12)
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect();
                    Some(format!("{head}…{tail}"))
                } else {
                    Some(text.into_owned())
                }
            }
            _ => None,
        })
        .collect();
    let prefix = if has_root { "/" } else { "" };
    let depth = comps.len();
    if comps.len() <= 6 {
        format!("{prefix}{} ({depth} levels)", comps.join("/"))
    } else {
        let n = comps.len();
        format!(
            "{prefix}{}/{}/…/{}/{} ({depth} levels)",
            comps[0],
            comps[1],
            comps[n - 2],
            comps[n - 1]
        )
    }
}

pub(super) fn run_on_snapshot_stack<T: Send, F: FnOnce() -> Result<T, String> + Send>(
    name: &str,
    f: F,
) -> Result<T, String> {
    ensure_snapshot_nofile_budget();
    std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .name(name.to_owned())
            .stack_size(SNAPSHOT_WORKER_STACK_SIZE)
            .spawn_scoped(scope, f)
            .map_err(|e| format!("Failed to spawn {name} worker thread: {e}"))?;
        match handle.join() {
            Ok(result) => result,
            Err(_) => {
                Err(std::io::Error::other(format!("{name} worker thread panicked")).to_string())
            }
        }
    })
}

fn readlinkat_fd(dir_fd: RawFd, name: &OsStr) -> std::io::Result<PathBuf> {
    let mut cap = 256usize;
    loop {
        let mut buf = vec![0u8; cap];
        let n = with_cstr_os(name, |c_name| {
            let n = unsafe {
                libc::readlinkat(
                    dir_fd,
                    c_name.as_ptr(),
                    buf.as_mut_ptr() as *mut libc::c_char,
                    buf.len(),
                )
            };
            if n < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(n as usize)
            }
        })
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))??;
        if n < buf.len() {
            buf.truncate(n);
            return Ok(PathBuf::from(OsString::from_vec(buf)));
        }
        if cap >= 65536 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "symlink target exceeds maximum length",
            ));
        }
        cap *= 2;
    }
}

#[derive(Debug)]
enum OpenDirError {
    NotFound(PathBuf),
    Symlink(PathBuf),
    NotDirectory(PathBuf),
    Other(String),
}

impl OpenDirError {
    fn into_message(self) -> String {
        match self {
            OpenDirError::NotFound(p) => format!("Directory {} does not exist", p.display()),
            OpenDirError::Symlink(p) => format!(
                "Ancestor directory {} is a symlink (symlink traversal prohibited)",
                p.display()
            ),
            OpenDirError::NotDirectory(p) => {
                format!("Runtime target ancestor {} is not a directory", p.display())
            }
            OpenDirError::Other(msg) => msg,
        }
    }
}

fn cstr_from_os(s: &OsStr) -> Result<CString, String> {
    CString::new(s.as_bytes()).map_err(|e| format!("Invalid path component (contains NUL): {e}"))
}

pub(super) fn cstr_from_os_io(s: &OsStr) -> std::io::Result<CString> {
    CString::new(s.as_bytes()).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))
}

/// Calls `f` with `s` as a C string. A file name is at most 255 bytes, so names stay on the
/// stack; longer strings such as symlink targets use the heap. Rejects embedded NULs.
fn with_cstr_os<R>(s: &OsStr, f: impl FnOnce(&CStr) -> R) -> Result<R, std::ffi::NulError> {
    let bytes = s.as_bytes();
    let mut buf = [0u8; 256];
    if bytes.len() < buf.len() {
        buf[..bytes.len()].copy_from_slice(bytes);
        if let Ok(c_str) = CStr::from_bytes_with_nul(&buf[..=bytes.len()]) {
            return Ok(f(c_str));
        }
    }
    CString::new(bytes).map(|c_str| f(&c_str))
}

/// Runs the system call `call` on the name `s`, reporting a negative result as `errno`.
fn call_with_name(
    s: &OsStr,
    call: impl FnOnce(*const libc::c_char) -> libc::c_int,
) -> std::io::Result<libc::c_int> {
    with_cstr_os(s, |c_str| match call(c_str.as_ptr()) {
        rc if rc < 0 => Err(std::io::Error::last_os_error()),
        rc => Ok(rc),
    })
    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?
}

/// Opens a subdirectory. Fails when `name` is a symlink or anything but a directory.
fn open_subdir_at(dir_fd: RawFd, name: &OsStr) -> std::io::Result<OwnedFd> {
    let raw = call_with_name(name, |c_name| unsafe {
        libc::openat(
            dir_fd,
            c_name,
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    })?;
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

/// Opens a file for reading without following a symlink or blocking on a FIFO. The caller must
/// check the type of the opened file.
fn open_file_at(dir_fd: RawFd, name: &OsStr) -> std::io::Result<std::fs::File> {
    let raw = call_with_name(name, |c_name| unsafe {
        libc::openat(
            dir_fd,
            c_name,
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    })?;
    Ok(unsafe { std::fs::File::from_raw_fd(raw) })
}

/// Creates a file for writing. Fails when `name` exists, even as a symlink.
fn create_file_at(dir_fd: RawFd, name: &OsStr) -> std::io::Result<std::fs::File> {
    let raw = call_with_name(name, |c_name| unsafe {
        libc::openat(
            dir_fd,
            c_name,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600,
        )
    })?;
    Ok(unsafe { std::fs::File::from_raw_fd(raw) })
}

pub(super) fn fstat_fd(fd: RawFd) -> std::io::Result<libc::stat> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(st)
}

#[cfg(test)]
thread_local! {
    /// How often this thread has called `fstatat_nofollow`.
    static STAT_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn fstatat_nofollow(dir_fd: RawFd, name: &OsStr) -> std::io::Result<libc::stat> {
    #[cfg(test)]
    STAT_CALLS.set(STAT_CALLS.get() + 1);
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    call_with_name(name, |c_name| unsafe {
        libc::fstatat(dir_fd, c_name, &mut st, libc::AT_SYMLINK_NOFOLLOW)
    })?;
    Ok(st)
}

/// Type bits (`S_IFMT`) of a directory entry. Asks the filesystem only when `readdir` did not
/// report the type. The entry can be replaced at any time, so whoever opens it must still use
/// `O_NOFOLLOW` and `O_DIRECTORY`, or check the type of the opened file.
fn entry_type_at(dir_fd: RawFd, name: &OsStr, d_type: u8) -> std::io::Result<libc::mode_t> {
    if d_type == libc::DT_UNKNOWN {
        return Ok(fstatat_nofollow(dir_fd, name)?.st_mode & libc::S_IFMT);
    }
    // Same as DTTOIF in <dirent.h>.
    Ok(libc::mode_t::from(d_type) << 12)
}

/// Whether `readdir` reported a type other than a directory.
fn is_known_non_dir(d_type: u8) -> bool {
    d_type != libc::DT_DIR && d_type != libc::DT_UNKNOWN
}

fn is_symlink_openat_err(err: &std::io::Error, dir_fd: RawFd, c_name: &CStr) -> bool {
    if err.raw_os_error() == Some(libc::ELOOP) {
        return true;
    }
    if err.raw_os_error() == Some(libc::ENOTDIR) {
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstatat(dir_fd, c_name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) }
            == 0
        {
            return (st.st_mode & libc::S_IFMT) == libc::S_IFLNK;
        }
    }
    false
}

fn open_dir_chain_nofollow_io(
    dir_path: &Path,
    fs_root: Option<&Path>,
    create: bool,
) -> Result<OwnedFd, OpenDirError> {
    if !dir_path.is_absolute() {
        return Err(OpenDirError::Other(format!(
            "Directory path must be absolute: {}",
            dir_path.display()
        )));
    }
    let root_c = CString::new("/").expect("static '/' has no NUL");
    let root_raw = unsafe {
        libc::open(
            root_c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if root_raw < 0 {
        return Err(OpenDirError::Other(format!(
            "Failed to open '/': {}",
            std::io::Error::last_os_error()
        )));
    }
    let mut cur_fd = unsafe { OwnedFd::from_raw_fd(root_raw) };
    let mut current_path = PathBuf::from("/");

    for component in dir_path.components() {
        match component {
            Component::RootDir | Component::CurDir => continue,
            Component::ParentDir | Component::Prefix(_) => {
                return Err(OpenDirError::Other(format!(
                    "Unsafe path component in directory path: {}",
                    dir_path.display()
                )));
            }
            Component::Normal(part) => {
                current_path.push(part);
                let c_part = cstr_from_os(part).map_err(OpenDirError::Other)?;
                let mut next_raw = unsafe {
                    libc::openat(
                        cur_fd.as_raw_fd(),
                        c_part.as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                };
                if next_raw < 0 {
                    let err = std::io::Error::last_os_error();
                    if is_symlink_openat_err(&err, cur_fd.as_raw_fd(), &c_part) {
                        if is_trusted_merged_usr_symlink(&current_path, fs_root) {
                            // Resolve usr/<alias> directly via O_NOFOLLOW from the same parent fd
                            // so a symlink swap cannot escape the root or redirect traversal.
                            let c_usr = CString::new("usr").expect("static 'usr' has no NUL");
                            let usr_raw = unsafe {
                                libc::openat(
                                    cur_fd.as_raw_fd(),
                                    c_usr.as_ptr(),
                                    libc::O_RDONLY
                                        | libc::O_DIRECTORY
                                        | libc::O_NOFOLLOW
                                        | libc::O_CLOEXEC,
                                )
                            };
                            if usr_raw < 0 {
                                return Err(OpenDirError::Other(format!(
                                    "Failed to open trusted merged-/usr parent for {}: {}",
                                    current_path.display(),
                                    std::io::Error::last_os_error()
                                )));
                            }
                            let usr_fd = unsafe { OwnedFd::from_raw_fd(usr_raw) };
                            next_raw = unsafe {
                                libc::openat(
                                    usr_fd.as_raw_fd(),
                                    c_part.as_ptr(),
                                    libc::O_RDONLY
                                        | libc::O_DIRECTORY
                                        | libc::O_NOFOLLOW
                                        | libc::O_CLOEXEC,
                                )
                            };
                            if next_raw < 0 {
                                return Err(OpenDirError::Other(format!(
                                    "Failed to open trusted merged-/usr directory {}: {}",
                                    current_path.display(),
                                    std::io::Error::last_os_error()
                                )));
                            }
                        } else {
                            return Err(OpenDirError::Symlink(current_path));
                        }
                    } else if err.raw_os_error() == Some(libc::ENOTDIR) {
                        return Err(OpenDirError::NotDirectory(current_path));
                    } else if err.kind() == std::io::ErrorKind::NotFound {
                        if !create {
                            return Err(OpenDirError::NotFound(current_path));
                        }
                        let mk_rc =
                            unsafe { libc::mkdirat(cur_fd.as_raw_fd(), c_part.as_ptr(), 0o755) };
                        if mk_rc != 0 {
                            let mk_err = std::io::Error::last_os_error();
                            if mk_err.kind() != std::io::ErrorKind::AlreadyExists {
                                return Err(OpenDirError::Other(format!(
                                    "Failed to create directory {}: {}",
                                    current_path.display(),
                                    mk_err
                                )));
                            }
                        }
                        next_raw = unsafe {
                            libc::openat(
                                cur_fd.as_raw_fd(),
                                c_part.as_ptr(),
                                libc::O_RDONLY
                                    | libc::O_DIRECTORY
                                    | libc::O_NOFOLLOW
                                    | libc::O_CLOEXEC,
                            )
                        };
                        if next_raw < 0 {
                            let open_err = std::io::Error::last_os_error();
                            if is_symlink_openat_err(&open_err, cur_fd.as_raw_fd(), &c_part) {
                                return Err(OpenDirError::Symlink(current_path));
                            }
                            if open_err.raw_os_error() == Some(libc::ENOTDIR) {
                                return Err(OpenDirError::NotDirectory(current_path));
                            }
                            return Err(OpenDirError::Other(format!(
                                "Failed to open created directory {}: {}",
                                current_path.display(),
                                open_err
                            )));
                        }
                    } else {
                        return Err(OpenDirError::Other(format!(
                            "Failed to open directory {}: {}",
                            current_path.display(),
                            err
                        )));
                    }
                }
                cur_fd = unsafe { OwnedFd::from_raw_fd(next_raw) };
            }
        }
    }
    Ok(cur_fd)
}

pub(super) fn open_dir_chain_nofollow(
    dir_path: &Path,
    fs_root: Option<&Path>,
    create: bool,
) -> Result<OwnedFd, String> {
    open_dir_chain_nofollow_io(dir_path, fs_root, create).map_err(OpenDirError::into_message)
}

pub(super) fn apply_fd_owner_and_mode(
    fd: RawFd,
    uid: u32,
    gid: u32,
    mode: u32,
) -> std::io::Result<()> {
    apply_fd_owner_and_mode_as(unsafe { libc::geteuid() } == 0, fd, uid, gid, mode)
}

/// Only root can give files away, so the owner is left alone unless `is_root`.
fn apply_fd_owner_and_mode_as(
    is_root: bool,
    fd: RawFd,
    uid: u32,
    gid: u32,
    mode: u32,
) -> std::io::Result<()> {
    if is_root && unsafe { libc::fchown(fd, uid as libc::uid_t, gid as libc::gid_t) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if unsafe { libc::fchmod(fd, (mode & 0o7777) as libc::mode_t) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

pub(super) fn fchownat_nofollow(
    dir_fd: RawFd,
    name: &OsStr,
    uid: u32,
    gid: u32,
) -> std::io::Result<()> {
    call_with_name(name, |c_name| unsafe {
        libc::fchownat(
            dir_fd,
            c_name,
            uid as libc::uid_t,
            gid as libc::gid_t,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    })?;
    Ok(())
}

/// Device and inode of a directory entry, or `None` when it is absent.
pub(super) fn entry_id(dir_fd: RawFd, name: &OsStr) -> std::io::Result<Option<(u64, u64)>> {
    #[cfg(test)]
    if let Some(stale) = stale_lookup(dir_fd, name) {
        return Ok(stale);
    }
    match fstatat_nofollow(dir_fd, name) {
        Ok(st) => Ok(Some((st.st_dev, st.st_ino))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// Run `rename` and check any error it reports. NFS and FUSE can report an error for a rename
/// that was carried out; it counts as done when the same inode is now at the destination and
/// the source is gone. Mirrors `checked_rename` in `packages/lib/state_restore.sh`.
fn checked_rename(
    src_dir_fd: RawFd,
    src_name: &OsStr,
    dst_dir_fd: RawFd,
    dst_name: &OsStr,
    rename: impl FnOnce() -> std::io::Result<()>,
) -> std::io::Result<()> {
    let before = entry_id(src_dir_fd, src_name);
    let result = rename();
    #[cfg(test)]
    let result = match (result, rename_fault(dst_dir_fd, dst_name)) {
        (Ok(()), Some(fault)) => {
            let mut stale = STALE_LOOKUPS.lock().unwrap();
            if fault.stale_source {
                stale.push((
                    dir_id(src_dir_fd),
                    src_name.into(),
                    *before.as_ref().unwrap(),
                ));
            }
            if fault.stale_destination {
                stale.push((dir_id(dst_dir_fd), dst_name.into(), None));
            }
            Err(std::io::Error::from_raw_os_error(fault.errno))
        }
        (result, _) => result,
    };
    if result.is_err() {
        if let (Ok(Some(id)), Ok(Some(moved)), Ok(None)) = (
            before,
            entry_id(dst_dir_fd, dst_name),
            entry_id(src_dir_fd, src_name),
        ) {
            if id == moved {
                return Ok(());
            }
        }
    }
    result
}

pub(super) fn renameat_fd(
    src_dir_fd: RawFd,
    src_name: &OsStr,
    dst_dir_fd: RawFd,
    dst_name: &OsStr,
) -> std::io::Result<()> {
    checked_rename(src_dir_fd, src_name, dst_dir_fd, dst_name, || {
        renameat_raw(src_dir_fd, src_name, dst_dir_fd, dst_name)
    })
}

pub(super) fn renameat_noreplace_fd(
    src_dir_fd: RawFd,
    src_name: &OsStr,
    dst_dir_fd: RawFd,
    dst_name: &OsStr,
) -> std::io::Result<()> {
    checked_rename(src_dir_fd, src_name, dst_dir_fd, dst_name, || {
        renameat_noreplace_raw(src_dir_fd, src_name, dst_dir_fd, dst_name)
    })
}

fn renameat_raw(
    src_dir_fd: RawFd,
    src_name: &OsStr,
    dst_dir_fd: RawFd,
    dst_name: &OsStr,
) -> std::io::Result<()> {
    let c_src = cstr_from_os_io(src_name)?;
    let c_dst = cstr_from_os_io(dst_name)?;
    if unsafe { libc::renameat(src_dir_fd, c_src.as_ptr(), dst_dir_fd, c_dst.as_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn renameat_noreplace_raw(
    src_dir_fd: RawFd,
    src_name: &OsStr,
    dst_dir_fd: RawFd,
    dst_name: &OsStr,
) -> std::io::Result<()> {
    let c_src = cstr_from_os_io(src_name)?;
    let c_dst = cstr_from_os_io(dst_name)?;
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            src_dir_fd,
            c_src.as_ptr(),
            dst_dir_fd,
            c_dst.as_ptr(),
            libc::RENAME_NOREPLACE as libc::c_uint,
        )
    };
    if rc == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    if matches!(
        err.raw_os_error(),
        Some(libc::EINVAL) | Some(libc::ENOSYS) | Some(libc::EOPNOTSUPP)
    ) {
        // Fallback for kernels/filesystems without RENAME_NOREPLACE (e.g. NFS or FUSE);
        // retains an inherent check-to-rename window where a concurrent entry in the
        // target directory could be replaced.
        return match fstatat_nofollow(dst_dir_fd, dst_name) {
            Ok(_) => Err(std::io::Error::from_raw_os_error(libc::EEXIST)),
            Err(stat_err) if stat_err.kind() == std::io::ErrorKind::NotFound => {
                renameat_raw(src_dir_fd, src_name, dst_dir_fd, dst_name)
            }
            Err(stat_err) => Err(stat_err),
        };
    }
    Err(err)
}

pub(super) fn unlinkat_fd(dir_fd: RawFd, name: &OsStr, is_dir: bool) -> std::io::Result<()> {
    let flags = if is_dir { libc::AT_REMOVEDIR } else { 0 };
    call_with_name(name, |c_name| unsafe {
        libc::unlinkat(dir_fd, c_name, flags)
    })?;
    Ok(())
}

/// Calls `visit` with the name and `d_type` of every entry except `.` and `..`.
fn for_each_entry_at(dir_fd: RawFd, mut visit: impl FnMut(&OsStr, u8)) -> std::io::Result<()> {
    let dup_fd = unsafe { libc::fcntl(dir_fd, libc::F_DUPFD_CLOEXEC, 0) };
    if dup_fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let dir_ptr = unsafe { libc::fdopendir(dup_fd) };
    if dir_ptr.is_null() {
        let err = std::io::Error::last_os_error();
        unsafe { libc::close(dup_fd) };
        return Err(err);
    }
    unsafe { libc::rewinddir(dir_ptr) };
    let mut read_err = None;
    loop {
        unsafe { *libc::__errno_location() = 0 };
        let entry = unsafe { libc::readdir(dir_ptr) };
        if entry.is_null() {
            let err_no = unsafe { *libc::__errno_location() };
            if err_no != 0 {
                read_err = Some(std::io::Error::from_raw_os_error(err_no));
            }
            break;
        }
        let name_bytes = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()).to_bytes() };
        if name_bytes == b"." || name_bytes == b".." {
            continue;
        }
        visit(OsStr::from_bytes(name_bytes), unsafe { (*entry).d_type });
    }
    unsafe { libc::closedir(dir_ptr) };
    match read_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

pub(super) fn read_dir_names_at(dir_fd: RawFd) -> std::io::Result<Vec<OsString>> {
    let mut names = Vec::new();
    for_each_entry_at(dir_fd, |name, _| names.push(name.to_os_string()))?;
    Ok(names)
}

/// Entry names with the `d_type` that `readdir` reported, which is `DT_UNKNOWN` on filesystems
/// that do not store it.
pub(super) fn read_dir_entries_at(dir_fd: RawFd) -> std::io::Result<Vec<(OsString, u8)>> {
    read_matching_entries_at(dir_fd, |_, _| true)
}

/// Like `read_dir_entries_at`, but keeps only the entries that `keep` accepts.
fn read_matching_entries_at(
    dir_fd: RawFd,
    keep: impl Fn(&OsStr, u8) -> bool,
) -> std::io::Result<Vec<(OsString, u8)>> {
    let mut entries = Vec::new();
    for_each_entry_at(dir_fd, |name, d_type| {
        if keep(name, d_type) {
            entries.push((name.to_os_string(), d_type));
        }
    })?;
    Ok(entries)
}

/// Subdirectories, receipt files and entries of unknown type.
fn read_dirs_and_receipts_at(dir_fd: RawFd) -> std::io::Result<Vec<(OsString, u8)>> {
    read_matching_entries_at(dir_fd, |name, d_type| match d_type {
        libc::DT_DIR | libc::DT_UNKNOWN => true,
        libc::DT_REG => is_receipt_file_name(&name.to_string_lossy()),
        _ => false,
    })
}

/// Unlinks an entry that `readdir` did not report as a directory. Returns false when it has to
/// be handled as a directory after all.
fn unlink_known_non_dir(dir_fd: RawFd, name: &OsStr, d_type: u8) -> std::io::Result<bool> {
    if !is_known_non_dir(d_type) {
        return Ok(false);
    }
    match unlinkat_fd(dir_fd, name, false) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) if e.raw_os_error() == Some(libc::EISDIR) => Ok(false),
        Err(e) => Err(e),
    }
}

pub(super) fn rmtree_at(
    dir_fd: RawFd,
    name: &OsStr,
    root_dev: Option<u64>,
    depth: usize,
) -> std::io::Result<()> {
    let st = match fstatat_nofollow(dir_fd, name) {
        Ok(st) => st,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
        return unlinkat_fd(dir_fd, name, false);
    }
    if depth > MAX_RESTORE_WALK_DEPTH {
        return Err(std::io::Error::other(format_depth_exceeded_error(
            Path::new(name),
            Path::new(""),
            depth,
            DepthErrorPhase::PostSwap,
        )));
    }
    if let Some(expected_dev) = root_dev {
        if st.st_dev != expected_dev {
            return Err(std::io::Error::from_raw_os_error(libc::EXDEV));
        }
    }
    let cur_dev = root_dev.unwrap_or(st.st_dev);
    let sub_fd = open_subdir_at(dir_fd, name)?;
    let sub_st = fstat_fd(sub_fd.as_raw_fd())?;
    if sub_st.st_dev != cur_dev {
        return Err(std::io::Error::from_raw_os_error(libc::EXDEV));
    }
    if (sub_st.st_mode & 0o700) != 0o700 {
        let _ = unsafe { libc::fchmod(sub_fd.as_raw_fd(), (sub_st.st_mode & 0o7777) | 0o700) };
    }
    for (child, d_type) in read_dir_entries_at(sub_fd.as_raw_fd())? {
        if !unlink_known_non_dir(sub_fd.as_raw_fd(), &child, d_type)? {
            rmtree_at(sub_fd.as_raw_fd(), &child, Some(cur_dev), depth + 1)?;
        }
    }
    drop(sub_fd);
    unlinkat_fd(dir_fd, name, true)
}

fn verify_live_dir_depth_fd(
    parent_fd: RawFd,
    name: &OsStr,
    target_path: &Path,
    filter: RuntimeFilter,
) -> Result<(), String> {
    let Ok(root_fd) = open_subdir_at(parent_fd, name) else {
        return Ok(());
    };

    fn walk_depth_fd(
        curr_fd: RawFd,
        target_path: &Path,
        rel_path: &mut PathBuf,
        filter: RuntimeFilter,
        depth: usize,
    ) -> Result<(), String> {
        if depth > MAX_RESTORE_WALK_DEPTH {
            return Err(format_depth_exceeded_error(
                target_path,
                rel_path,
                depth,
                DepthErrorPhase::Precheck,
            ));
        }
        let Ok(subdirs) = read_matching_entries_at(curr_fd, |_, d_type| !is_known_non_dir(d_type))
        else {
            return Ok(());
        };
        for (fname, d_type) in subdirs {
            if !entry_type_at(curr_fd, &fname, d_type).is_ok_and(|kind| kind == libc::S_IFDIR) {
                continue;
            }
            rel_path.push(&fname);
            // Skip excluded subtrees: retain moves them as a single renameat without recursing.
            if !filter.excludes(rel_path, true) {
                if let Ok(sub_fd) = open_subdir_at(curr_fd, &fname) {
                    walk_depth_fd(sub_fd.as_raw_fd(), target_path, rel_path, filter, depth + 1)?;
                }
            }
            rel_path.pop();
        }
        Ok(())
    }

    walk_depth_fd(
        root_fd.as_raw_fd(),
        target_path,
        &mut PathBuf::new(),
        filter,
        0,
    )
}

pub(super) fn remove_created_dir_if_owned(parent_fd: RawFd, name: &OsStr, euid: u32) {
    if let Ok(cur) = fstatat_nofollow(parent_fd, name) {
        let mode = cur.st_mode & 0o7777;
        if (cur.st_mode & libc::S_IFMT) == libc::S_IFDIR
            && cur.st_uid == euid
            && (mode & !libc::S_ISGID) == 0o700
        {
            let _ = unlinkat_fd(parent_fd, name, true);
        }
    }
}

pub(super) fn create_private_stage_dir(
    parent_fd: RawFd,
    prefix: &str,
) -> Result<(OsString, OwnedFd, u64, u64), String> {
    let euid = unsafe { libc::geteuid() };
    let stage_name = OsString::from(format!(".{prefix}-{}", uuid::Uuid::new_v4()));
    let c_name = cstr_from_os(&stage_name)?;
    if unsafe { libc::mkdirat(parent_fd, c_name.as_ptr(), 0o700) } != 0 {
        return Err(format!(
            "Failed to create private stage dir {}: {}",
            stage_name.to_string_lossy(),
            std::io::Error::last_os_error()
        ));
    }
    let stage_raw = unsafe {
        libc::openat(
            parent_fd,
            c_name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if stage_raw < 0 {
        let err = std::io::Error::last_os_error();
        remove_created_dir_if_owned(parent_fd, &stage_name, euid);
        return Err(format!(
            "Failed to open private stage dir {}: {}",
            stage_name.to_string_lossy(),
            err
        ));
    }
    let stage_fd = unsafe { OwnedFd::from_raw_fd(stage_raw) };
    let remove_if_same_inode = |expected_dev: u64, expected_ino: u64| {
        if let Ok(cur) = fstatat_nofollow(parent_fd, &stage_name) {
            if cur.st_dev == expected_dev && cur.st_ino == expected_ino {
                let _ = unlinkat_fd(parent_fd, &stage_name, true);
            }
        }
    };
    let mut st = match fstat_fd(stage_fd.as_raw_fd()) {
        Ok(s) => s,
        Err(e) => return Err(format!("Failed to stat private stage dir: {e}")),
    };
    let dev = st.st_dev;
    let ino = st.st_ino;
    if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR || st.st_uid != euid {
        remove_if_same_inode(dev, ino);
        return Err(format!(
            "Private stage dir {} failed ownership verification",
            stage_name.to_string_lossy()
        ));
    }
    let cur_mode = st.st_mode & 0o7777;
    if (cur_mode & !libc::S_ISGID) != 0o700 {
        remove_if_same_inode(dev, ino);
        return Err(format!(
            "Private stage dir {} failed mode verification",
            stage_name.to_string_lossy()
        ));
    }
    // Clear inherited S_ISGID from setgid parent directories directly on the open fd.
    if cur_mode != 0o700 {
        if unsafe { libc::fchmod(stage_fd.as_raw_fd(), 0o700) } != 0 {
            let err = std::io::Error::last_os_error();
            remove_if_same_inode(dev, ino);
            return Err(format!(
                "Failed to fchmod private stage dir {}: {}",
                stage_name.to_string_lossy(),
                err
            ));
        }
        st = match fstat_fd(stage_fd.as_raw_fd()) {
            Ok(s) => s,
            Err(e) => {
                remove_if_same_inode(dev, ino);
                return Err(format!("Failed to re-stat private stage dir: {e}"));
            }
        };
    }
    let empty = match read_dir_names_at(stage_fd.as_raw_fd()) {
        Ok(names) => names.is_empty(),
        Err(e) => {
            remove_if_same_inode(dev, ino);
            return Err(format!("Failed to verify empty private stage dir: {e}"));
        }
    };
    if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR
        || st.st_uid != euid
        || (st.st_mode & 0o7777) != 0o700
        || !empty
    {
        remove_if_same_inode(dev, ino);
        return Err(format!(
            "Private stage dir {} failed ownership/mode verification",
            stage_name.to_string_lossy()
        ));
    }
    Ok((stage_name, stage_fd, st.st_dev, st.st_ino))
}

fn cleanup_private_stage_dir_with_path(
    parent_fd: RawFd,
    stage_name: &OsStr,
    stage_fd: RawFd,
    expected_dev: u64,
    expected_ino: u64,
    stage_path: Option<&Path>,
) {
    let stage_label = stage_path
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| stage_name.to_string_lossy().into_owned());
    let mut entry_failed = false;
    if let Ok(children) = read_dir_names_at(stage_fd) {
        for child in children {
            if let Err(err) = rmtree_at(stage_fd, &child, Some(expected_dev), 0) {
                entry_failed = true;
                tracing::warn!(
                    path = %stage_label,
                    entry = %child.to_string_lossy(),
                    %err,
                    "Refused or failed to remove restore stage entry (e.g. separate mount, btrfs subvolume, or depth limit); leaving stage directory intact"
                );
            }
        }
    }
    if let Ok(st) = fstatat_nofollow(parent_fd, stage_name) {
        if st.st_dev == expected_dev && st.st_ino == expected_ino {
            if let Err(err) = unlinkat_fd(parent_fd, stage_name, true) {
                if !entry_failed {
                    tracing::warn!(
                        path = %stage_label,
                        %err,
                        "Restore stage directory left in place after cleanup (e.g. separate mount or btrfs subvolume)"
                    );
                }
            }
        }
    }
}

#[derive(Debug)]
pub enum RuntimeSnapshotEntry {
    Absent {
        target_path: PathBuf,
        kind: RuntimeTargetKind,
    },
    File {
        target_path: PathBuf,
        backup_path: PathBuf,
        mode: u32,
        uid: u32,
        gid: u32,
    },
    Symlink {
        target_path: PathBuf,
        link_target: PathBuf,
    },
    Directory {
        target_path: PathBuf,
        backup_path: PathBuf,
        mode: u32,
        uid: u32,
        gid: u32,
    },
}

#[derive(Debug)]
pub struct PackageRuntimeSnapshot {
    pub package_id: String,
    pub backup_root: PathBuf,
    pub entries: Vec<RuntimeSnapshotEntry>,
    pub embedded_receipts: Vec<FileSnapshot>,
    pub preserve_on_drop: bool,
    pub fs_root: Option<PathBuf>,
}

pub(super) fn force_remove_backup_tree(path: &Path) {
    #[cfg(not(unix))]
    {
        let _ = std::fs::remove_dir_all(path);
    }
    #[cfg(unix)]
    {
        // Iterative fd-relative walker removes backup trees of arbitrary depth (including
        // restrictive 0000/0500 directories and trees nested beyond PATH_MAX) directly without
        // recursing on the caller's stack or following symlinks.
        let Ok(c_path) = cstr_from_os(path.as_os_str()) else {
            return;
        };
        let mut root_raw = unsafe {
            libc::open(
                c_path.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if root_raw < 0 {
            let open_err = std::io::Error::last_os_error();
            if open_err.kind() == std::io::ErrorKind::PermissionDenied
                && std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
            {
                // AT_SYMLINK_NOFOLLOW uses fchmodat2 on Linux 6.6+, and glibc 2.32+ emulates it
                // on older kernels. Where neither works the chmod fails and the tree is left
                // behind, rather than chmodding through a path that could become a symlink.
                let _ = unsafe {
                    libc::fchmodat(
                        libc::AT_FDCWD,
                        c_path.as_ptr(),
                        0o700,
                        libc::AT_SYMLINK_NOFOLLOW,
                    )
                };
                root_raw = unsafe {
                    libc::open(
                        c_path.as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                };
            }
        }
        if root_raw < 0 {
            let _ = std::fs::remove_file(path);
            return;
        }
        let root_fd = unsafe { OwnedFd::from_raw_fd(root_raw) };
        if let Ok(st) = fstat_fd(root_fd.as_raw_fd()) {
            if (st.st_mode & 0o700) != 0o700 {
                let _ = unsafe { libc::fchmod(root_fd.as_raw_fd(), (st.st_mode & 0o7777) | 0o700) };
            }
        }
        let initial_entries = read_dir_entries_at(root_fd.as_raw_fd()).unwrap_or_default();
        type Frame = (OwnedFd, Vec<(OsString, u8)>, Option<OsString>);
        let mut stack: Vec<Frame> = vec![(root_fd, initial_entries, None)];
        while let Some(frame) = stack.last_mut() {
            if let Some((child, d_type)) = frame.1.pop() {
                let dir_fd = frame.0.as_raw_fd();
                if unlink_known_non_dir(dir_fd, &child, d_type).unwrap_or(true) {
                    continue;
                }
                let Ok(st) = fstatat_nofollow(dir_fd, &child) else {
                    continue;
                };
                if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
                    let _ = unlinkat_fd(dir_fd, &child, false);
                    continue;
                }
                let Ok(c_child) = cstr_from_os(&child) else {
                    continue;
                };
                let mut sub_raw = unsafe {
                    libc::openat(
                        dir_fd,
                        c_child.as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                };
                if sub_raw < 0 {
                    // Never chmod through a path that could follow a symlink (see above).
                    let _ = unsafe {
                        libc::fchmodat(dir_fd, c_child.as_ptr(), 0o700, libc::AT_SYMLINK_NOFOLLOW)
                    };
                    sub_raw = unsafe {
                        libc::openat(
                            dir_fd,
                            c_child.as_ptr(),
                            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                        )
                    };
                }
                if sub_raw < 0 {
                    continue;
                }
                let sub_fd = unsafe { OwnedFd::from_raw_fd(sub_raw) };
                if let Ok(sub_st) = fstat_fd(sub_fd.as_raw_fd()) {
                    if (sub_st.st_mode & 0o700) != 0o700 {
                        let _ = unsafe {
                            libc::fchmod(sub_fd.as_raw_fd(), (sub_st.st_mode & 0o7777) | 0o700)
                        };
                    }
                }
                let children = read_dir_entries_at(sub_fd.as_raw_fd()).unwrap_or_default();
                stack.push((sub_fd, children, Some(child)));
            } else {
                let (_done_fd, _, child_name) = stack.pop().unwrap();
                drop(_done_fd);
                if let Some(name) = child_name {
                    if let Some(parent_frame) = stack.last() {
                        let _ = unlinkat_fd(parent_frame.0.as_raw_fd(), &name, true);
                    }
                }
            }
        }
        let _ = std::fs::remove_dir(path);
    }
}

impl Drop for PackageRuntimeSnapshot {
    fn drop(&mut self) {
        // After a crash nobody knows how far the change got, so the way back must stay.
        if self.preserve_on_drop || std::thread::panicking() {
            tracing::warn!(
                package = %self.package_id,
                backup_root = %self.backup_root.display(),
                "Preserved package runtime recovery snapshot on disk for manual recovery"
            );
        } else {
            force_remove_backup_tree(&self.backup_root);
        }
    }
}

/// Size of the buffer for copies that go through user space.
const COPY_BUFFER_SIZE: usize = 128 * 1024;
/// Runs of zeros of this length become holes when a sparse file is copied.
const ZERO_RUN_SIZE: usize = 64 * 1024;

/// What one copy has learned about its source and destination filesystems, so that the files
/// after the first do not ask again. The destination must stay on one filesystem.
struct CopyContext {
    is_root: bool,
    /// Device whose files last turned out not to be clonable to the destination.
    no_reflink_from: Option<u64>,
    /// Same for `copy_file_range`.
    no_copy_range_from: Option<u64>,
    /// Free space at the last check, less what this copy has needed since.
    cached_dst_avail: Option<u64>,
    buffer: Vec<u8>,
}

/// The attributes of a source file that its copy needs.
struct SourceMeta {
    dev: u64,
    blocks: u64,
    len: u64,
    uid: u32,
    gid: u32,
    mode: u32,
}

impl SourceMeta {
    fn from_stat(st: &libc::stat) -> Self {
        Self {
            dev: st.st_dev,
            blocks: st.st_blocks.max(0) as u64,
            len: st.st_size.max(0) as u64,
            uid: st.st_uid,
            gid: st.st_gid,
            mode: st.st_mode,
        }
    }

    fn allocated_bytes(&self) -> u64 {
        self.blocks.saturating_mul(512)
    }
}

impl CopyContext {
    fn new() -> Self {
        Self {
            is_root: unsafe { libc::geteuid() } == 0,
            no_reflink_from: None,
            no_copy_range_from: None,
            cached_dst_avail: None,
            buffer: Vec::new(),
        }
    }

    /// Checks that `needed` bytes fit on the destination, and sets them aside. Returns the free
    /// space when they do not. Asks the filesystem again before it refuses.
    fn reserve_space(&mut self, dst_dir_fd: RawFd, needed: u64) -> Result<(), u64> {
        if self.cached_dst_avail.is_none_or(|avail| needed > avail) {
            let mut vfs: libc::statvfs = unsafe { std::mem::zeroed() };
            self.cached_dst_avail = (unsafe { libc::fstatvfs(dst_dir_fd, &mut vfs) } == 0)
                .then(|| (vfs.f_bavail as u64).saturating_mul(vfs.f_frsize as u64));
        }
        match &mut self.cached_dst_avail {
            Some(avail) if needed > *avail => Err(*avail),
            Some(avail) => {
                *avail -= needed;
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Makes `dst` share the blocks of `src` where the filesystem can do that.
    #[cfg(target_os = "linux")]
    fn try_reflink(&mut self, src: &std::fs::File, dst: &std::fs::File, dev: u64) -> bool {
        if self.no_reflink_from == Some(dev) {
            return false;
        }
        if unsafe { libc::ioctl(dst.as_raw_fd(), libc::FICLONE, src.as_raw_fd()) } == 0 {
            return true;
        }
        // EINVAL and ETXTBSY can be about this one file: btrfs reports EINVAL for a file with
        // copy-on-write turned off, and its other files can still be cloned.
        if matches!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::EOPNOTSUPP | libc::EXDEV | libc::ENOTTY | libc::ENOSYS | libc::EBADF)
        ) {
            self.no_reflink_from = Some(dev);
        }
        false
    }

    /// Copies `len` bytes between two newly opened files, inside the kernel where possible.
    fn copy_dense(
        &mut self,
        mut src: &std::fs::File,
        mut dst: &std::fs::File,
        dev: u64,
        len: u64,
    ) -> std::io::Result<()> {
        use std::io::{Read, Write};
        let mut copied = 0u64;
        #[cfg(target_os = "linux")]
        while copied < len && self.no_copy_range_from != Some(dev) {
            let n = unsafe {
                libc::copy_file_range(
                    src.as_raw_fd(),
                    std::ptr::null_mut(),
                    dst.as_raw_fd(),
                    std::ptr::null_mut(),
                    (len - copied).min(1 << 30) as usize,
                    0,
                )
            };
            if n > 0 {
                copied += n as u64;
                continue;
            }
            if n == 0 {
                break;
            }
            let err = std::io::Error::last_os_error();
            match err.raw_os_error() {
                Some(libc::EINTR) => {}
                Some(libc::ENOSYS | libc::EXDEV | libc::EOPNOTSUPP) => {
                    self.no_copy_range_from = Some(dev);
                }
                // About this one file, for example an active swap file.
                Some(libc::EINVAL | libc::EPERM | libc::EBADF | libc::ETXTBSY) => break,
                _ => return Err(err),
            }
        }
        // Both files are positioned after the bytes copied so far.
        if copied < len {
            self.buffer.resize(COPY_BUFFER_SIZE, 0);
        }
        while copied < len {
            let want = (len - copied).min(COPY_BUFFER_SIZE as u64) as usize;
            match src.read(&mut self.buffer[..want]) {
                Ok(0) => break,
                Ok(n) => {
                    dst.write_all(&self.buffer[..n])?;
                    copied += n as u64;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        if copied < len {
            // The source shrank after its size was read.
            dst.set_len(len)?;
        }
        Ok(())
    }

    /// Copies `start..end` to the same place in `dst`, leaving runs of zeros as holes.
    fn copy_range_sparse(
        &mut self,
        src: &std::fs::File,
        dst: &std::fs::File,
        start: u64,
        end: u64,
    ) -> std::io::Result<()> {
        use std::os::unix::fs::FileExt;
        self.buffer.resize(COPY_BUFFER_SIZE, 0);
        let mut offset = start;
        while offset < end {
            let want = (end - offset).min(ZERO_RUN_SIZE as u64) as usize;
            let n = match src.read_at(&mut self.buffer[..want], offset) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            let data = &self.buffer[..n];
            let is_zero = |block: &[u8]| block.iter().fold(0, |bits, byte| bits | byte) == 0;
            if !data.chunks(1024).all(is_zero) {
                dst.write_all_at(data, offset)?;
            }
            offset += n as u64;
        }
        Ok(())
    }

    /// Copies a file that has fewer blocks than its length needs. `dst` already has its length,
    /// so everything that is not written stays a hole.
    fn copy_sparse(
        &mut self,
        src: &std::fs::File,
        dst: &std::fs::File,
        len: u64,
    ) -> std::io::Result<()> {
        #[cfg(target_os = "linux")]
        {
            let src_fd = src.as_raw_fd();
            let mut offset: u64 = 0;
            while offset < len {
                let data_start =
                    unsafe { libc::lseek(src_fd, offset as libc::off_t, libc::SEEK_DATA) };
                if data_start < 0 {
                    if std::io::Error::last_os_error().raw_os_error() == Some(libc::ENXIO) {
                        return Ok(());
                    }
                    // SEEK_DATA is not supported here: look for zeros in the whole file.
                    return self.copy_range_sparse(src, dst, 0, len);
                }
                let data_start = data_start as u64;
                if data_start >= len {
                    return Ok(());
                }
                let next_hole =
                    unsafe { libc::lseek(src_fd, data_start as libc::off_t, libc::SEEK_HOLE) };
                let extent_end = if next_hole < 0 {
                    len
                } else {
                    (next_hole as u64).min(len)
                };
                if extent_end <= data_start {
                    return Ok(());
                }
                self.copy_range_sparse(src, dst, data_start, extent_end)?;
                offset = extent_end;
            }
            Ok(())
        }
        #[cfg(not(target_os = "linux"))]
        self.copy_range_sparse(src, dst, 0, len)
    }
}

fn copy_open_file_to_dir_fd(
    ctx: &mut CopyContext,
    src_file: &std::fs::File,
    src_display: &Path,
    dst_dir_fd: RawFd,
    dst_name: &OsStr,
    meta: &SourceMeta,
    override_meta: Option<(u32, u32, u32)>,
) -> Result<(), String> {
    let needed_bytes = meta.allocated_bytes();
    if let Err(avail_bytes) = ctx.reserve_space(dst_dir_fd, needed_bytes) {
        return Err(format!(
            "Insufficient disk space to snapshot {}: need {} bytes, available {} bytes",
            src_display.display(),
            needed_bytes,
            avail_bytes
        ));
    }

    #[cfg(test)]
    {
        if std::env::var("AETHERFLOW_TEST_FORCE_DISK_FULL").is_ok() {
            return Err(format!(
                "Insufficient disk space to snapshot {}: need 1000000000 bytes, available 0 bytes",
                src_display.display()
            ));
        }
    }

    let dst_file = create_file_at(dst_dir_fd, dst_name)
        .map_err(|e| format!("Failed to create {}: {}", dst_name.to_string_lossy(), e))?;

    #[cfg(target_os = "linux")]
    let reflink_ok = meta.len > 0 && ctx.try_reflink(src_file, &dst_file, meta.dev);
    #[cfg(not(target_os = "linux"))]
    let reflink_ok = false;

    let copied = if reflink_ok || meta.len == 0 {
        Ok(())
    } else if needed_bytes >= meta.len {
        ctx.copy_dense(src_file, &dst_file, meta.dev, meta.len)
            .map_err(|e| format!("Failed to copy file {}: {}", src_display.display(), e))
    } else {
        dst_file
            .set_len(meta.len)
            .map_err(|e| format!("Failed to set len on {}: {}", dst_name.to_string_lossy(), e))
            .and_then(|()| {
                ctx.copy_sparse(src_file, &dst_file, meta.len).map_err(|e| {
                    format!("Failed to copy range in {}: {}", src_display.display(), e)
                })
            })
    };

    let (target_mode, target_uid, target_gid) =
        override_meta.unwrap_or((meta.mode, meta.uid, meta.gid));
    let finished = copied.and_then(|()| {
        apply_fd_owner_and_mode_as(
            ctx.is_root,
            dst_file.as_raw_fd(),
            target_uid,
            target_gid,
            target_mode,
        )
        .map_err(|e| {
            format!(
                "Failed to apply owner/mode on {}: {}",
                dst_name.to_string_lossy(),
                e
            )
        })
    });
    drop(dst_file);
    if finished.is_err() {
        let _ = unlinkat_fd(dst_dir_fd, dst_name, false);
    }
    finished
}

/// Attributes of an opened file, or an error when it is not a regular file. The entry can be
/// replaced between the directory listing and the open.
fn fstat_regular_file(file: &std::fs::File, display: &Path) -> Result<libc::stat, String> {
    match fstat_fd(file.as_raw_fd()) {
        Ok(st) if (st.st_mode & libc::S_IFMT) == libc::S_IFREG => Ok(st),
        _ => Err(format!(
            "Snapshot source {} is no longer a regular file",
            display.display()
        )),
    }
}

fn copy_file_to_dir_fd(
    src: &Path,
    dst_dir_fd: RawFd,
    dst_name: &OsStr,
    meta: &std::fs::Metadata,
    override_meta: Option<(u32, u32, u32)>,
) -> Result<(), String> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let mut source = std::fs::OpenOptions::new();
    source.read(true);
    source.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let src_file = source
        .open(src)
        .map_err(|e| format!("Failed to open {}: {}", src.display(), e))?;
    fstat_regular_file(&src_file, src)?;
    copy_open_file_to_dir_fd(
        &mut CopyContext::new(),
        &src_file,
        src,
        dst_dir_fd,
        dst_name,
        &SourceMeta {
            dev: meta.dev(),
            blocks: meta.blocks(),
            len: meta.len(),
            uid: meta.uid(),
            gid: meta.gid(),
            mode: meta.mode(),
        },
        override_meta,
    )
}

fn copy_live_receipts_to_stage_fd(
    live_parent_fd: RawFd,
    live_name: &OsStr,
    stage_root_fd: RawFd,
    filter: RuntimeFilter,
) -> Result<(), String> {
    let Ok(live_fd) = open_subdir_at(live_parent_fd, live_name) else {
        return Ok(());
    };

    fn walk_fd(
        curr_live_fd: RawFd,
        rel_path: &mut PathBuf,
        curr_stage_fd: RawFd,
        filter: RuntimeFilter,
        depth: usize,
    ) -> Result<(), String> {
        if depth > MAX_RESTORE_WALK_DEPTH {
            return Err(format_depth_exceeded_error(
                Path::new("."),
                rel_path,
                depth,
                DepthErrorPhase::Precheck,
            ));
        }
        let Ok(entries) = read_dirs_and_receipts_at(curr_live_fd) else {
            return Ok(());
        };
        for (fname, d_type) in entries {
            let Ok(ftype) = entry_type_at(curr_live_fd, &fname, d_type) else {
                continue;
            };
            if ftype == libc::S_IFDIR {
                rel_path.push(&fname);
                // Deliberately skip directories absent from the snapshot: Phase 3 deletes any
                // untracked receipt under a snapshot-absent directory anyway, so creating one
                // here would only leave an empty directory behind (more faithful than base) and
                // avoids extra walks on planted post-capture directory chains.
                if !filter.excludes(rel_path, true) {
                    if let (Ok(sub_stage_fd), Ok(sub_live_fd)) = (
                        open_subdir_at(curr_stage_fd, &fname),
                        open_subdir_at(curr_live_fd, &fname),
                    ) {
                        walk_fd(
                            sub_live_fd.as_raw_fd(),
                            rel_path,
                            sub_stage_fd.as_raw_fd(),
                            filter,
                            depth + 1,
                        )?;
                    }
                }
                rel_path.pop();
            } else if ftype == libc::S_IFREG && is_receipt_file_name(&fname.to_string_lossy()) {
                let Ok(mut src_file) = open_file_at(curr_live_fd, &fname) else {
                    continue;
                };
                if !src_file.metadata().is_ok_and(|m| m.is_file()) {
                    continue;
                }
                let _ = unlinkat_fd(curr_stage_fd, &fname, false);
                let Ok(mut dst_file) = create_file_at(curr_stage_fd, &fname) else {
                    continue;
                };
                let _ = std::io::copy(&mut src_file, &mut dst_file);
            }
        }
        Ok(())
    }

    walk_fd(
        live_fd.as_raw_fd(),
        &mut PathBuf::new(),
        stage_root_fd,
        filter,
        0,
    )
}

fn remove_untracked_receipt_files_fd(
    dir: &Path,
    fs_root: Option<&Path>,
    embedded: &[FileSnapshot],
    filter: RuntimeFilter,
) {
    let Ok(root_fd) = open_dir_chain_nofollow_io(dir, fs_root, false) else {
        return;
    };
    struct Walk<'a> {
        embedded: HashSet<&'a Path>,
        filter: RuntimeFilter,
        /// The current entry, and the same relative to the root of the walk.
        path: PathBuf,
        rel: PathBuf,
    }
    impl Walk<'_> {
        fn walk_fd(&mut self, curr_fd: RawFd, depth: usize) {
            if depth > MAX_RESTORE_WALK_DEPTH {
                tracing::warn!(
                    path = %self.path.display(),
                    max_depth = MAX_RESTORE_WALK_DEPTH,
                    "Stopping untracked receipt cleanup at maximum walk depth"
                );
                return;
            }
            let Ok(entries) = read_dirs_and_receipts_at(curr_fd) else {
                return;
            };
            for (fname, d_type) in entries {
                let Ok(ftype) = entry_type_at(curr_fd, &fname, d_type) else {
                    continue;
                };
                self.path.push(&fname);
                self.rel.push(&fname);
                if ftype == libc::S_IFDIR {
                    if !self.filter.excludes(&self.rel, true) {
                        if let Ok(sub_fd) = open_subdir_at(curr_fd, &fname) {
                            self.walk_fd(sub_fd.as_raw_fd(), depth + 1);
                        }
                    }
                } else if ftype == libc::S_IFREG
                    && is_receipt_file_name(&fname.to_string_lossy())
                    && !self.embedded.contains(self.path.as_path())
                {
                    let _ = unlinkat_fd(curr_fd, &fname, false);
                }
                self.path.pop();
                self.rel.pop();
            }
        }
    }
    Walk {
        embedded: embedded.iter().map(|snap| snap.path.as_path()).collect(),
        filter,
        path: dir.to_path_buf(),
        rel: PathBuf::new(),
    }
    .walk_fd(root_fd.as_raw_fd(), 0);
}

/// One recursive directory copy.
struct TreeCopy<'a> {
    root: &'a Path,
    /// The current entry relative to `root`, and the same including `root`.
    rel: PathBuf,
    src: PathBuf,
    embedded_receipts: Option<&'a mut Vec<FileSnapshot>>,
    filter: RuntimeFilter,
    budget: Option<&'a mut SnapshotBudget>,
    phase: DepthErrorPhase,
    ctx: CopyContext,
}

impl TreeCopy<'_> {
    fn copy_dir_fd_recursive_at(
        &mut self,
        src_dir_fd: RawFd,
        dst_parent_fd: RawFd,
        dst_name: &OsStr,
        apply_final_mode: bool,
        depth: usize,
    ) -> Result<OwnedFd, String> {
        if depth > MAX_RESTORE_WALK_DEPTH {
            return Err(format_depth_exceeded_error(
                self.root, &self.rel, depth, self.phase,
            ));
        }
        let src_st = fstat_fd(src_dir_fd).map_err(|e| {
            format!(
                "Failed to stat {}: {}",
                clip_path_for_error(&self.root.join(&self.rel)),
                e
            )
        })?;
        call_with_name(dst_name, |c_name| unsafe {
            libc::mkdirat(dst_parent_fd, c_name, 0o700)
        })
        .map_err(|e| format!("Failed to create dir {}: {}", dst_name.to_string_lossy(), e))?;
        let dst_fd = open_subdir_at(dst_parent_fd, dst_name).map_err(|err| {
            remove_created_dir_if_owned(dst_parent_fd, dst_name, unsafe { libc::geteuid() });
            format!(
                "Failed to open created dir {}: {}",
                dst_name.to_string_lossy(),
                err
            )
        })?;

        // PermissionDenied is never skipped. A partial directory backup would
        // delete unread files such as mode 000 databases on restore.
        let entries = self.included_entries_at(src_dir_fd).map_err(|e| {
            format!(
                "Failed to read dir {}: {}",
                clip_path_for_error(&self.root.join(&self.rel)),
                e
            )
        })?;
        for (file_name, d_type) in entries {
            self.rel.push(&file_name);
            self.src.push(&file_name);
            self.copy_entry_at(src_dir_fd, &file_name, d_type, dst_fd.as_raw_fd(), depth)?;
            self.rel.pop();
            self.src.pop();
        }
        if apply_final_mode {
            apply_fd_owner_and_mode_as(
                self.ctx.is_root,
                dst_fd.as_raw_fd(),
                src_st.st_uid,
                src_st.st_gid,
                src_st.st_mode,
            )
            .map_err(|e| {
                format!(
                    "Failed to apply owner/mode on {}: {}",
                    dst_name.to_string_lossy(),
                    e
                )
            })?;
        }
        Ok(dst_fd)
    }

    /// Entries of the directory at `self.rel` to copy. Drops excluded names while reading, as a
    /// library or upload directory can hold far more of them than entries to keep. An entry of
    /// unknown type stays, because the filter needs the type.
    fn included_entries_at(&mut self, dir_fd: RawFd) -> std::io::Result<Vec<(OsString, u8)>> {
        let mut entries = Vec::new();
        for_each_entry_at(dir_fd, |name, d_type| {
            if name.to_string_lossy().contains(".af-backup.") {
                return;
            }
            if d_type != libc::DT_UNKNOWN && self.filter != RuntimeFilter::None {
                self.rel.push(name);
                let excluded = self.filter.excludes(&self.rel, d_type == libc::DT_DIR);
                self.rel.pop();
                if excluded {
                    return;
                }
            }
            entries.push((name.to_os_string(), d_type));
        })?;
        Ok(entries)
    }

    /// Copies the entry at `self.rel`, which `included_entries_at` returned. Opening it fails,
    /// and with it the whole copy, when it is no longer of the type `d_type`.
    fn copy_entry_at(
        &mut self,
        src_dir_fd: RawFd,
        name: &OsStr,
        d_type: u8,
        dst_dir_fd: RawFd,
        depth: usize,
    ) -> Result<(), String> {
        let stat_error =
            |src: &Path, e| format!("Failed to stat {}: {}", clip_path_for_error(src), e);
        let ftype =
            entry_type_at(src_dir_fd, name, d_type).map_err(|e| stat_error(&self.src, e))?;
        if d_type == libc::DT_UNKNOWN && self.filter.excludes(&self.rel, ftype == libc::S_IFDIR) {
            return Ok(());
        }
        match ftype {
            libc::S_IFLNK => self.copy_symlink_at(src_dir_fd, name, dst_dir_fd),
            libc::S_IFDIR => {
                let sub_src_fd = open_subdir_at(src_dir_fd, name).map_err(|e| {
                    format!(
                        "Failed to open dir {}: {}",
                        clip_path_for_error(&self.src),
                        e
                    )
                })?;
                self.copy_dir_fd_recursive_at(
                    sub_src_fd.as_raw_fd(),
                    dst_dir_fd,
                    name,
                    true,
                    depth + 1,
                )?;
                Ok(())
            }
            libc::S_IFREG => {
                if self.embedded_receipts.is_some() && is_receipt_file_name(&name.to_string_lossy())
                {
                    let st =
                        fstatat_nofollow(src_dir_fd, name).map_err(|e| stat_error(&self.src, e))?;
                    return self.embed_receipt(st.st_size.max(0) as u64);
                }
                self.copy_file_at(src_dir_fd, name, dst_dir_fd)
            }
            _ => Ok(()),
        }
    }

    fn copy_symlink_at(
        &mut self,
        src_dir_fd: RawFd,
        name: &OsStr,
        dst_dir_fd: RawFd,
    ) -> Result<(), String> {
        let target = readlinkat_fd(src_dir_fd, name).map_err(|e| {
            format!(
                "Failed to read symlink {}: {}",
                clip_path_for_error(&self.src),
                e
            )
        })?;
        // Only root can give the copy an owner.
        let owner = if self.ctx.is_root {
            let st = fstatat_nofollow(src_dir_fd, name)
                .map_err(|e| format!("Failed to stat {}: {}", clip_path_for_error(&self.src), e))?;
            Some((st.st_uid, st.st_gid))
        } else {
            None
        };
        with_cstr_os(target.as_os_str(), |c_target| {
            call_with_name(name, |c_name| unsafe {
                libc::symlinkat(c_target.as_ptr(), dst_dir_fd, c_name)
            })
        })
        .map_err(|e| format!("Invalid path component (contains NUL): {e}"))?
        .map_err(|e| format!("Failed to create symlink {}: {}", name.to_string_lossy(), e))?;
        if let Some((uid, gid)) = owner {
            let _ = fchownat_nofollow(dst_dir_fd, name, uid, gid);
        }
        Ok(())
    }

    /// Records the receipt at `self.src` instead of copying it.
    fn embed_receipt(&mut self, size: u64) -> Result<(), String> {
        if let Some(budget) = self.budget.as_deref_mut() {
            budget.charge(&self.src, size)?;
        }
        let state = read_file_entry_bounded_nofollow(&self.src, 1024 * 1024)?;
        if let Some(receipts) = self.embedded_receipts.as_deref_mut() {
            receipts.push(FileSnapshot {
                path: self.src.clone(),
                state,
            });
        }
        Ok(())
    }

    fn copy_file_at(
        &mut self,
        src_dir_fd: RawFd,
        name: &OsStr,
        dst_dir_fd: RawFd,
    ) -> Result<(), String> {
        let copy_error = |src: &Path, e: String| {
            format!("Failed to copy file {}: {}", clip_path_for_error(src), e)
        };
        let src_file = open_file_at(src_dir_fd, name).map_err(|e| {
            let open_error = format!("Failed to open {}: {}", clip_path_for_error(&self.src), e);
            copy_error(&self.src, open_error)
        })?;
        let st = fstat_regular_file(&src_file, &self.src).map_err(|e| copy_error(&self.src, e))?;
        if let Some(budget) = self.budget.as_deref_mut() {
            budget.charge(&self.src, st.st_size.max(0) as u64)?;
        }
        copy_open_file_to_dir_fd(
            &mut self.ctx,
            &src_file,
            &self.src,
            dst_dir_fd,
            name,
            &SourceMeta::from_stat(&st),
            None,
        )
        .map_err(|e| copy_error(&self.src, e))
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn copy_dir_recursive_at(
    src: &Path,
    dst_parent_fd: RawFd,
    dst_name: &OsStr,
    root: &Path,
    embedded_receipts: Option<&mut Vec<FileSnapshot>>,
    filter: RuntimeFilter,
    budget: Option<&mut SnapshotBudget>,
    apply_final_mode: bool,
    depth: usize,
) -> Result<OwnedFd, String> {
    let phase = if budget.is_some() {
        DepthErrorPhase::Capture
    } else {
        DepthErrorPhase::Precheck
    };
    let c_src = cstr_from_os(src.as_os_str())?;
    let src_raw = unsafe {
        libc::open(
            c_src.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if src_raw < 0 {
        return Err(format!(
            "Failed to open dir {}: {}",
            clip_path_for_error(src),
            std::io::Error::last_os_error()
        ));
    }
    let src_fd = unsafe { OwnedFd::from_raw_fd(src_raw) };
    TreeCopy {
        root,
        rel: PathBuf::new(),
        src: root.to_path_buf(),
        embedded_receipts,
        filter,
        budget,
        phase,
        ctx: CopyContext::new(),
    }
    .copy_dir_fd_recursive_at(
        src_fd.as_raw_fd(),
        dst_parent_fd,
        dst_name,
        apply_final_mode,
        depth,
    )
}

#[derive(Debug)]
struct StagedRuntimeItem {
    parent_fd: OwnedFd,
    stage_dir_fd: OwnedFd,
    stage_dir_name: OsString,
    stage_dir_dev: u64,
    stage_dir_ino: u64,
    target_path: PathBuf,
    target_name: OsString,
    is_dir: bool,
}

#[derive(Debug)]
pub(super) struct CommittedSwap {
    pub(super) target_path: PathBuf,
    #[allow(dead_code)]
    pub(super) old_path: Option<PathBuf>,
    pub(super) retained: Vec<PathBuf>,
}

#[derive(Debug)]
struct CommittedRuntimeSwap {
    parent_fd: OwnedFd,
    stage_dir_fd: OwnedFd,
    stage_dir_name: OsString,
    stage_dir_dev: u64,
    stage_dir_ino: u64,
    target_name: OsString,
    had_target: bool,
    swap: CommittedSwap,
}

fn open_subdir_nofollow_io(parent_fd: RawFd, rel: &Path) -> std::io::Result<OwnedFd> {
    let dup_fd = unsafe { libc::fcntl(parent_fd, libc::F_DUPFD_CLOEXEC, 0) };
    if dup_fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut cur_fd = unsafe { OwnedFd::from_raw_fd(dup_fd) };
    for comp in rel.components() {
        match comp {
            Component::CurDir => continue,
            Component::Normal(part) => {
                let c_part = cstr_from_os_io(part)?;
                let next_raw = unsafe {
                    libc::openat(
                        cur_fd.as_raw_fd(),
                        c_part.as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                };
                if next_raw < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                cur_fd = unsafe { OwnedFd::from_raw_fd(next_raw) };
            }
            _ => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("Unsafe relative path component in {}", rel.display()),
                ));
            }
        }
    }
    Ok(cur_fd)
}

impl CommittedRuntimeSwap {
    fn preserved_old_path(&self) -> PathBuf {
        self.swap
            .target_path
            .parent()
            .unwrap_or_else(|| Path::new("/"))
            .join(&self.stage_dir_name)
            .join("old")
    }

    fn revert(self) -> std::io::Result<()> {
        if self.had_target && !self.swap.retained.is_empty() {
            let preserved = self.preserved_old_path();
            let target_root_fd =
                open_subdir_nofollow_io(self.parent_fd.as_raw_fd(), Path::new(&self.target_name))
                    .map_err(|e| {
                        std::io::Error::other(format!(
                            "Failed to open {} to move retained payloads back ({e}); retained payloads remain under {}; the pre-restore tree is at {}",
                            self.swap.target_path.display(),
                            self.swap.target_path.display(),
                            preserved.display()
                        ))
                    })?;
            let old_root_fd =
                open_subdir_nofollow_io(self.stage_dir_fd.as_raw_fd(), Path::new("old")).map_err(
                    |e| {
                        std::io::Error::other(format!(
                            "Failed to open {} to move retained payloads back ({e}); retained payloads remain under {}; the pre-restore tree is at {}",
                            preserved.display(),
                            self.swap.target_path.display(),
                            preserved.display()
                        ))
                    },
                )?;
            for rel in &self.swap.retained {
                let target_payload = self.swap.target_path.join(rel);
                let map_retained_err = |e: std::io::Error| {
                    std::io::Error::other(format!(
                        "Failed to move retained payload {} back ({e}); retained payloads from {} (at {}) onward remain under {}; the pre-restore tree, including payloads already moved back, is at {}",
                        rel.display(),
                        rel.display(),
                        target_payload.display(),
                        self.swap.target_path.display(),
                        preserved.display()
                    ))
                };
                let rel_parent = rel.parent().unwrap_or_else(|| Path::new(""));
                let leaf = rel.file_name().ok_or_else(|| {
                    map_retained_err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "retained path has no leaf name",
                    ))
                })?;
                let src_parent_fd = open_subdir_nofollow_io(target_root_fd.as_raw_fd(), rel_parent)
                    .map_err(map_retained_err)?;
                let dst_parent_fd = open_subdir_nofollow_io(old_root_fd.as_raw_fd(), rel_parent)
                    .map_err(map_retained_err)?;
                renameat_noreplace_fd(
                    src_parent_fd.as_raw_fd(),
                    leaf,
                    dst_parent_fd.as_raw_fd(),
                    leaf,
                )
                .map_err(map_retained_err)?;
            }
        }
        let reverted_name = OsStr::new("reverted");
        let moved_target_aside = match renameat_fd(
            self.parent_fd.as_raw_fd(),
            &self.target_name,
            self.stage_dir_fd.as_raw_fd(),
            reverted_name,
        ) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => {
                // Keep stage_dir_fd (including stage/old) intact for manual recovery.
                return Err(std::io::Error::other(format!(
                    "Failed to move {} aside during revert ({e}); pre-restore data preserved at {}",
                    self.swap.target_path.display(),
                    self.preserved_old_path().display()
                )));
            }
        };
        #[cfg(test)]
        {
            if let Ok(guard) = RESTORE_BEFORE_REVERT_MOVE_BACK_HOOK.lock() {
                if let Some(hook) = guard.as_ref() {
                    hook(
                        &self.swap.target_path,
                        &self.stage_dir_name,
                        &self.target_name,
                    );
                }
            }
        }
        if self.had_target {
            if let Err(e) = renameat_fd(
                self.stage_dir_fd.as_raw_fd(),
                OsStr::new("old"),
                self.parent_fd.as_raw_fd(),
                &self.target_name,
            ) {
                // Never delete stage/old or stage/reverted when move-back fails.
                return Err(std::io::Error::other(format!(
                    "Failed to move pre-restore tree back to {} ({e}); pre-restore data preserved at {}",
                    self.swap.target_path.display(),
                    self.preserved_old_path().display()
                )));
            }
        }
        let stage_path = self
            .swap
            .target_path
            .parent()
            .unwrap_or_else(|| Path::new("/"))
            .join(&self.stage_dir_name);
        if moved_target_aside {
            if let Err(err) = rmtree_at(
                self.stage_dir_fd.as_raw_fd(),
                reverted_name,
                Some(self.stage_dir_dev),
                0,
            ) {
                tracing::warn!(
                    path = %stage_path.join(reverted_name).display(),
                    %err,
                    "Refused or failed to remove reverted runtime stage entry; leaving stage directory intact"
                );
            }
        }
        cleanup_private_stage_dir_with_path(
            self.parent_fd.as_raw_fd(),
            &self.stage_dir_name,
            self.stage_dir_fd.as_raw_fd(),
            self.stage_dir_dev,
            self.stage_dir_ino,
            Some(&stage_path),
        );
        Ok(())
    }

    fn finish_cleanup(self) {
        let stage_path = self
            .swap
            .target_path
            .parent()
            .unwrap_or_else(|| Path::new("/"))
            .join(&self.stage_dir_name);
        cleanup_private_stage_dir_with_path(
            self.parent_fd.as_raw_fd(),
            &self.stage_dir_name,
            self.stage_dir_fd.as_raw_fd(),
            self.stage_dir_dev,
            self.stage_dir_ino,
            Some(&stage_path),
        );
    }
}

struct ParkedAbsentEntry {
    parent_fd: OwnedFd,
    stage_dir_fd: OwnedFd,
    stage_dir_name: OsString,
    stage_dir_dev: u64,
    stage_dir_ino: u64,
    target_path: PathBuf,
    target_name: OsString,
}

impl ParkedAbsentEntry {
    fn revert(self) -> std::io::Result<()> {
        if let Err(e) = renameat_fd(
            self.stage_dir_fd.as_raw_fd(),
            OsStr::new("parked"),
            self.parent_fd.as_raw_fd(),
            &self.target_name,
        ) {
            let preserved = self
                .target_path
                .parent()
                .unwrap_or_else(|| Path::new("/"))
                .join(&self.stage_dir_name)
                .join("parked");
            return Err(std::io::Error::other(format!(
                "Failed to move parked absent target back to {} ({e}); preserved at {}",
                self.target_path.display(),
                preserved.display()
            )));
        }
        let stage_path = self
            .target_path
            .parent()
            .unwrap_or_else(|| Path::new("/"))
            .join(&self.stage_dir_name);
        cleanup_private_stage_dir_with_path(
            self.parent_fd.as_raw_fd(),
            &self.stage_dir_name,
            self.stage_dir_fd.as_raw_fd(),
            self.stage_dir_dev,
            self.stage_dir_ino,
            Some(&stage_path),
        );
        Ok(())
    }

    fn finish_cleanup(self) {
        let stage_path = self
            .target_path
            .parent()
            .unwrap_or_else(|| Path::new("/"))
            .join(&self.stage_dir_name);
        cleanup_private_stage_dir_with_path(
            self.parent_fd.as_raw_fd(),
            &self.stage_dir_name,
            self.stage_dir_fd.as_raw_fd(),
            self.stage_dir_dev,
            self.stage_dir_ino,
            Some(&stage_path),
        );
    }
}

#[cfg(test)]
pub(super) type RestorePhase2Hook = Box<dyn Fn(&Path, &OsStr, &OsStr) + Send + Sync + 'static>;

#[cfg(test)]
pub(super) type RetainParentMkdirHook = Box<dyn Fn(RawFd, &OsStr) + Send + Sync + 'static>;

/// Error to report for a rename that succeeded, and which ends go on showing the old state.
#[cfg(test)]
#[derive(Clone, Copy)]
pub(super) struct RenameFault {
    pub(super) errno: i32,
    pub(super) stale_source: bool,
    pub(super) stale_destination: bool,
}

/// Called with the destination of every rename that succeeded.
#[cfg(test)]
pub(super) type RenameFaultHook =
    Box<dyn Fn(RawFd, &OsStr) -> Option<RenameFault> + Send + Sync + 'static>;

#[cfg(test)]
pub(super) static RENAME_FAULT_HOOK: std::sync::Mutex<Option<RenameFaultHook>> =
    std::sync::Mutex::new(None);

#[cfg(test)]
fn rename_fault(dst_dir_fd: RawFd, dst_name: &OsStr) -> Option<RenameFault> {
    let guard = RENAME_FAULT_HOOK.lock().ok()?;
    guard.as_ref().and_then(|hook| hook(dst_dir_fd, dst_name))
}

/// Directory, entry name and what a lookup of it reports.
#[cfg(test)]
type StaleLookup = ((u64, u64), OsString, Option<(u64, u64)>);

#[cfg(test)]
pub(super) static STALE_LOOKUPS: std::sync::Mutex<Vec<StaleLookup>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(test)]
fn dir_id(dir_fd: RawFd) -> (u64, u64) {
    let st = fstat_fd(dir_fd).unwrap();
    (st.st_dev, st.st_ino)
}

#[cfg(test)]
fn stale_lookup(dir_fd: RawFd, name: &OsStr) -> Option<Option<(u64, u64)>> {
    let stale = STALE_LOOKUPS.lock().unwrap();
    stale
        .iter()
        .find(|(dir, entry, _)| entry == name && *dir == dir_id(dir_fd))
        .map(|(_, _, reported)| *reported)
}

#[cfg(test)]
pub(super) static RESTORE_BEFORE_SWAP_IN_HOOK: std::sync::Mutex<Option<RestorePhase2Hook>> =
    std::sync::Mutex::new(None);

#[cfg(test)]
pub(super) static RESTORE_BEFORE_STAGE_SWAP_HOOK: std::sync::Mutex<Option<RestorePhase2Hook>> =
    std::sync::Mutex::new(None);

#[cfg(test)]
pub(super) static RESTORE_BEFORE_RETAIN_HOOK: std::sync::Mutex<Option<RestorePhase2Hook>> =
    std::sync::Mutex::new(None);

#[cfg(test)]
pub(super) static RESTORE_BEFORE_REVERT_MOVE_BACK_HOOK: std::sync::Mutex<
    Option<RestorePhase2Hook>,
> = std::sync::Mutex::new(None);

#[cfg(test)]
pub(super) static RETAIN_AFTER_PARENT_MKDIR_HOOK: std::sync::Mutex<Option<RetainParentMkdirHook>> =
    std::sync::Mutex::new(None);

fn cleanup_staged_items(items: &[StagedRuntimeItem]) {
    for item in items {
        let stage_path = item
            .target_path
            .parent()
            .unwrap_or_else(|| Path::new("/"))
            .join(&item.stage_dir_name);
        cleanup_private_stage_dir_with_path(
            item.parent_fd.as_raw_fd(),
            &item.stage_dir_name,
            item.stage_dir_fd.as_raw_fd(),
            item.stage_dir_dev,
            item.stage_dir_ino,
            Some(&stage_path),
        );
    }
}

#[cfg(test)]
pub(super) static SNAPSHOT_CAPTURE_THREAD: std::sync::Mutex<Option<std::thread::ThreadId>> =
    std::sync::Mutex::new(None);

/// Find staging folders of shell restores that were killed partway since `since`.
///
/// A cancelled or timed-out installer is killed at once, so its own rollback cannot report
/// anything. `packages/lib/state_restore.sh` writes a `RECOVERY` file into
/// `.<name>.af-restore.<hex>` before it moves live data there, and removes it when the data is
/// back in place.
pub(super) fn find_interrupted_shell_restores(
    targets: &[PathBuf],
    fs_root: Option<&Path>,
    since: std::time::SystemTime,
) -> Vec<PathBuf> {
    // A network filesystem's clock can lag behind this one.
    let since = since
        .checked_sub(std::time::Duration::from_secs(60))
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    let euid = unsafe { libc::geteuid() };
    let mut found = std::collections::BTreeSet::new();
    let mut scan = |dir: &Path, prefix: &[u8]| {
        let Ok(dir_fd) = open_dir_chain_nofollow(dir, fs_root, false) else {
            return;
        };
        for name in read_dir_names_at(dir_fd.as_raw_fd()).unwrap_or_default() {
            let bytes = name.as_bytes();
            if !bytes.starts_with(prefix) || !bytes.windows(12).any(|w| w == b".af-restore.") {
                continue;
            }
            let Ok(stage_fd) = open_subdir_nofollow_io(dir_fd.as_raw_fd(), Path::new(&name)) else {
                continue;
            };
            let ours = fstat_fd(stage_fd.as_raw_fd()).is_ok_and(|st| {
                st.st_uid == euid && (st.st_mode & 0o7777) == 0o700 && st.st_mtime >= since
            });
            let has_note = fstatat_nofollow(stage_fd.as_raw_fd(), OsStr::new("RECOVERY"))
                .is_ok_and(|st| (st.st_mode & libc::S_IFMT) == libc::S_IFREG);
            if ours && has_note {
                found.insert(dir.join(&name));
            }
        }
    };
    for target in targets {
        if let (Some(parent), Some(name)) = (target.parent(), target.file_name()) {
            // The parent is shared with other apps, so only this target's own stages count.
            scan(parent, &[b".", name.as_bytes(), b".af-restore."].concat());
        }
        scan(target, b".");
    }
    found.into_iter().collect()
}

impl PackageRuntimeSnapshot {
    pub(super) fn target_paths(&self) -> Vec<PathBuf> {
        self.entries
            .iter()
            .map(|entry| match entry {
                RuntimeSnapshotEntry::Absent { target_path, .. }
                | RuntimeSnapshotEntry::File { target_path, .. }
                | RuntimeSnapshotEntry::Symlink { target_path, .. }
                | RuntimeSnapshotEntry::Directory { target_path, .. } => target_path.clone(),
            })
            .collect()
    }

    pub(super) async fn capture_blocking(
        package_id: String,
        units: Vec<String>,
        env_cfg: crate::PackageExecutionEnv,
    ) -> Result<Self, String> {
        tokio::task::spawn_blocking(move || Self::capture(&package_id, &units, &env_cfg, false))
            .await
            .map_err(|err| format!("Snapshot capture worker failed: {err}"))?
    }

    pub fn capture(
        package_id: &str,
        units: &[String],
        env_cfg: &crate::PackageExecutionEnv,
        ignore_permission_denied: bool,
    ) -> Result<Self, String> {
        run_on_snapshot_stack("af-snap-capture", || {
            Self::capture_inner(package_id, units, env_cfg, ignore_permission_denied)
        })
    }

    fn capture_inner(
        package_id: &str,
        units: &[String],
        env_cfg: &crate::PackageExecutionEnv,
        _ignore_permission_denied: bool,
    ) -> Result<Self, String> {
        #[cfg(test)]
        {
            *SNAPSHOT_CAPTURE_THREAD.lock().unwrap() = Some(std::thread::current().id());
        }
        let safe_pkg: String = package_id
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let folder_name = format!(".af-rt-snap-{}-{}", safe_pkg, uuid::Uuid::new_v4());
        let backup_root = prepare_runtime_snapshot_backup_root(&folder_name, env_cfg)?;
        // `backup_root` exists before any target is copied. If a later target
        // fails, `PackageRuntimeSnapshot` is never built, so its Drop cannot
        // remove the directory. Disarm the guard only after `Self` owns it.
        struct CaptureBackupGuard {
            path: PathBuf,
            armed: bool,
        }
        impl Drop for CaptureBackupGuard {
            fn drop(&mut self) {
                if self.armed {
                    force_remove_backup_tree(&self.path);
                }
            }
        }
        let mut backup_guard = CaptureBackupGuard {
            path: backup_root.clone(),
            armed: true,
        };
        // Open the already-validated backup_root once via O_DIRECTORY|O_NOFOLLOW so capture
        // never re-walks from '/' (preserving custom recovery roots under symlinked ancestors).
        let backup_root_c = cstr_from_os(backup_root.as_os_str())?;
        let backup_root_raw = unsafe {
            libc::open(
                backup_root_c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if backup_root_raw < 0 {
            return Err(format!(
                "Failed to open snapshot backup root {}: {}",
                backup_root.display(),
                std::io::Error::last_os_error()
            ));
        }
        let backup_root_fd = unsafe { OwnedFd::from_raw_fd(backup_root_raw) };

        let targets = candidate_runtime_targets(package_id, units, env_cfg);
        let mut budget = preflight_runtime_snapshot(
            package_id,
            env_cfg.fs_root.as_deref(),
            &backup_root,
            &targets,
        )?;
        let mut entries = Vec::new();
        let mut embedded_receipts = Vec::new();

        for (idx, (target_path, kind)) in targets.into_iter().enumerate() {
            let filter =
                RuntimeFilter::for_target(package_id, &target_path, env_cfg.fs_root.as_deref());
            verify_no_symlink_ancestors_with_root(&target_path, env_cfg.fs_root.as_deref())?;
            match std::fs::symlink_metadata(&target_path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    entries.push(RuntimeSnapshotEntry::Absent { target_path, kind });
                }
                Err(e) => {
                    return Err(format!(
                        "Failed to read metadata for {}: {}",
                        target_path.display(),
                        e
                    ));
                }
                Ok(meta) if meta.file_type().is_symlink() => {
                    let link_target = std::fs::read_link(&target_path).map_err(|e| {
                        format!("Failed to read link {}: {}", target_path.display(), e)
                    })?;
                    entries.push(RuntimeSnapshotEntry::Symlink {
                        target_path,
                        link_target,
                    });
                }
                Ok(meta) if meta.is_file() => {
                    budget.charge(&target_path, meta.len())?;
                    let file_name = target_path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy();
                    if is_receipt_file_name(&file_name) {
                        verify_no_symlink_ancestors_with_root(
                            &target_path,
                            env_cfg.fs_root.as_deref(),
                        )?;
                        let state = read_file_entry_bounded_nofollow(&target_path, 1024 * 1024)?;
                        embedded_receipts.push(FileSnapshot {
                            path: target_path.clone(),
                            state,
                        });
                        continue;
                    }
                    let entry_name = format!("entry_{idx}");
                    let backup_path = backup_root.join(&entry_name);
                    copy_file_to_dir_fd(
                        &target_path,
                        backup_root_fd.as_raw_fd(),
                        OsStr::new(&entry_name),
                        &meta,
                        None,
                    )?;
                    #[cfg(unix)]
                    let (mode, uid, gid) = {
                        use std::os::unix::fs::MetadataExt;
                        (meta.mode(), meta.uid(), meta.gid())
                    };
                    #[cfg(not(unix))]
                    let (mode, uid, gid) = (0o644, 0, 0);
                    entries.push(RuntimeSnapshotEntry::File {
                        target_path,
                        backup_path,
                        mode,
                        uid,
                        gid,
                    });
                }
                Ok(meta) if meta.is_dir() => {
                    let entry_name = format!("entry_{idx}");
                    let backup_path = backup_root.join(&entry_name);
                    let _ = copy_dir_recursive_at(
                        &target_path,
                        backup_root_fd.as_raw_fd(),
                        OsStr::new(&entry_name),
                        &target_path,
                        Some(&mut embedded_receipts),
                        filter,
                        Some(&mut budget),
                        true,
                        0,
                    )?;
                    #[cfg(unix)]
                    let (mode, uid, gid) = {
                        use std::os::unix::fs::MetadataExt;
                        (meta.mode(), meta.uid(), meta.gid())
                    };
                    #[cfg(not(unix))]
                    let (mode, uid, gid) = (0o755, 0, 0);
                    entries.push(RuntimeSnapshotEntry::Directory {
                        target_path,
                        backup_path,
                        mode,
                        uid,
                        gid,
                    });
                }
                _ => {}
            }
        }

        backup_guard.armed = false;
        Ok(Self {
            package_id: package_id.to_string(),
            backup_root,
            entries,
            embedded_receipts,
            preserve_on_drop: false,
            fs_root: env_cfg.fs_root.clone(),
        })
    }

    pub fn restore(&mut self) -> Result<(), String> {
        run_on_snapshot_stack("af-snap-restore", || self.restore_inner())
    }

    fn restore_inner(&mut self) -> Result<(), String> {
        fn dir_contains_any_non_dir_fd(
            dir_fd: RawFd,
            name: &OsStr,
            d_type: u8,
            target_path: &Path,
            rel_path: &Path,
            depth: usize,
        ) -> std::io::Result<bool> {
            if entry_type_at(dir_fd, name, d_type)? != libc::S_IFDIR {
                return Ok(true);
            }
            if depth > MAX_RESTORE_WALK_DEPTH {
                return Err(std::io::Error::other(format_depth_exceeded_error(
                    target_path,
                    rel_path,
                    depth,
                    DepthErrorPhase::Precheck,
                )));
            }
            let sub_fd = open_subdir_at(dir_fd, name)?;
            for (child, d_type) in read_dir_entries_at(sub_fd.as_raw_fd())? {
                let child_rel = rel_path.join(&child);
                if dir_contains_any_non_dir_fd(
                    sub_fd.as_raw_fd(),
                    &child,
                    d_type,
                    target_path,
                    &child_rel,
                    depth + 1,
                )? {
                    return Ok(true);
                }
            }
            Ok(false)
        }

        fn absent_filtered_dir_has_user_payloads_fd(
            curr_fd: RawFd,
            target_path: &Path,
            rel_path: &Path,
            filter: RuntimeFilter,
            depth: usize,
        ) -> std::io::Result<bool> {
            if depth > MAX_RESTORE_WALK_DEPTH {
                return Err(std::io::Error::other(format_depth_exceeded_error(
                    target_path,
                    rel_path,
                    depth,
                    DepthErrorPhase::Precheck,
                )));
            }
            for (fname, d_type) in read_dir_entries_at(curr_fd)? {
                let ftype = entry_type_at(curr_fd, &fname, d_type)?;
                let child_rel = rel_path.join(&fname);
                let excluded = filter.excludes(&child_rel, ftype == libc::S_IFDIR);
                if excluded {
                    if dir_contains_any_non_dir_fd(
                        curr_fd,
                        &fname,
                        d_type,
                        target_path,
                        &child_rel,
                        depth + 1,
                    )? {
                        return Ok(true);
                    }
                } else if ftype == libc::S_IFDIR {
                    let sub_fd = open_subdir_at(curr_fd, &fname)?;
                    if absent_filtered_dir_has_user_payloads_fd(
                        sub_fd.as_raw_fd(),
                        target_path,
                        &child_rel,
                        filter,
                        depth + 1,
                    )? {
                        return Ok(true);
                    }
                }
            }
            Ok(false)
        }

        // Phase 1 (Preflight & Stage — zero live mutations!)
        let mut staged_items: Vec<StagedRuntimeItem> = Vec::new();
        let mut absent_staged_targets: std::collections::HashSet<PathBuf> =
            std::collections::HashSet::new();

        for entry in &self.entries {
            let entry_target = match entry {
                RuntimeSnapshotEntry::Absent { target_path, .. } => target_path,
                RuntimeSnapshotEntry::File { target_path, .. } => target_path,
                RuntimeSnapshotEntry::Symlink { target_path, .. } => target_path,
                RuntimeSnapshotEntry::Directory { target_path, .. } => target_path,
            };
            let parent = match entry_target.parent() {
                Some(p) => p,
                None => {
                    cleanup_staged_items(&staged_items);
                    self.preserve_on_drop = true;
                    return Err(format!(
                        "Target path {} has no parent",
                        entry_target.display()
                    ));
                }
            };
            let target_name = match entry_target.file_name() {
                Some(n) => n.to_os_string(),
                None => {
                    cleanup_staged_items(&staged_items);
                    self.preserve_on_drop = true;
                    return Err(format!(
                        "Target path {} has no file name",
                        entry_target.display()
                    ));
                }
            };

            match entry {
                RuntimeSnapshotEntry::Absent { target_path, kind } => {
                    let parent_fd =
                        match open_dir_chain_nofollow_io(parent, self.fs_root.as_deref(), false) {
                            Ok(fd) => fd,
                            Err(OpenDirError::NotFound(_)) => continue,
                            Err(err) => {
                                cleanup_staged_items(&staged_items);
                                self.preserve_on_drop = true;
                                return Err(err.into_message());
                            }
                        };
                    match fstatat_nofollow(parent_fd.as_raw_fd(), &target_name) {
                        Ok(st) => {
                            let is_dir = (st.st_mode & libc::S_IFMT) == libc::S_IFDIR;
                            if *kind == RuntimeTargetKind::Directory && !is_dir {
                                cleanup_staged_items(&staged_items);
                                self.preserve_on_drop = true;
                                return Err(format!(
                                    "Runtime directory path {} blocked by non-directory entry (ENOTDIR)",
                                    target_path.display()
                                ));
                            }
                            if is_protected_root(target_path) {
                                cleanup_staged_items(&staged_items);
                                self.preserve_on_drop = true;
                                return Err(format!(
                                    "Refusing to delete protected root directory: {}",
                                    target_path.display()
                                ));
                            }
                            let filter = RuntimeFilter::for_target(
                                &self.package_id,
                                target_path,
                                self.fs_root.as_deref(),
                            );
                            if *kind == RuntimeTargetKind::Directory
                                && is_dir
                                && filter != RuntimeFilter::None
                            {
                                let c_target = match cstr_from_os(&target_name) {
                                    Ok(c) => c,
                                    Err(e) => {
                                        cleanup_staged_items(&staged_items);
                                        self.preserve_on_drop = true;
                                        return Err(e);
                                    }
                                };
                                let target_raw = unsafe {
                                    libc::openat(
                                        parent_fd.as_raw_fd(),
                                        c_target.as_ptr(),
                                        libc::O_RDONLY
                                            | libc::O_DIRECTORY
                                            | libc::O_NOFOLLOW
                                            | libc::O_CLOEXEC,
                                    )
                                };
                                if target_raw < 0 {
                                    let e = std::io::Error::last_os_error();
                                    cleanup_staged_items(&staged_items);
                                    self.preserve_on_drop = true;
                                    return Err(format!(
                                        "Failed to inspect absent filtered target {}: {}",
                                        target_path.display(),
                                        e
                                    ));
                                }
                                let target_fd = unsafe { OwnedFd::from_raw_fd(target_raw) };
                                let has_payloads = match absent_filtered_dir_has_user_payloads_fd(
                                    target_fd.as_raw_fd(),
                                    target_path,
                                    Path::new(""),
                                    filter,
                                    0,
                                ) {
                                    Ok(v) => v,
                                    Err(e) => {
                                        cleanup_staged_items(&staged_items);
                                        self.preserve_on_drop = true;
                                        return Err(format!(
                                            "Failed to inspect absent filtered target {}: {}",
                                            target_path.display(),
                                            e
                                        ));
                                    }
                                };
                                if has_payloads {
                                    let prefix =
                                        format!("{}.af-rt-stage", target_name.to_string_lossy());
                                    let (
                                        stage_dir_name,
                                        stage_dir_fd,
                                        stage_dir_dev,
                                        stage_dir_ino,
                                    ) = match create_private_stage_dir(
                                        parent_fd.as_raw_fd(),
                                        &prefix,
                                    ) {
                                        Ok(s) => s,
                                        Err(e) => {
                                            cleanup_staged_items(&staged_items);
                                            self.preserve_on_drop = true;
                                            return Err(e);
                                        }
                                    };
                                    let c_staged =
                                        CString::new("staged").expect("static name has no NUL");
                                    if unsafe {
                                        libc::mkdirat(
                                            stage_dir_fd.as_raw_fd(),
                                            c_staged.as_ptr(),
                                            0o700,
                                        )
                                    } != 0
                                    {
                                        let e = std::io::Error::last_os_error();
                                        let stage_full_path = parent.join(&stage_dir_name);
                                        cleanup_private_stage_dir_with_path(
                                            parent_fd.as_raw_fd(),
                                            &stage_dir_name,
                                            stage_dir_fd.as_raw_fd(),
                                            stage_dir_dev,
                                            stage_dir_ino,
                                            Some(&stage_full_path),
                                        );
                                        cleanup_staged_items(&staged_items);
                                        self.preserve_on_drop = true;
                                        return Err(format!(
                                            "Failed to stage absent filtered directory {}: {}",
                                            target_path.display(),
                                            e
                                        ));
                                    }
                                    let staged_raw = unsafe {
                                        libc::openat(
                                            stage_dir_fd.as_raw_fd(),
                                            c_staged.as_ptr(),
                                            libc::O_RDONLY
                                                | libc::O_DIRECTORY
                                                | libc::O_NOFOLLOW
                                                | libc::O_CLOEXEC,
                                        )
                                    };
                                    if staged_raw < 0 {
                                        let e = std::io::Error::last_os_error();
                                        let stage_full_path = parent.join(&stage_dir_name);
                                        cleanup_private_stage_dir_with_path(
                                            parent_fd.as_raw_fd(),
                                            &stage_dir_name,
                                            stage_dir_fd.as_raw_fd(),
                                            stage_dir_dev,
                                            stage_dir_ino,
                                            Some(&stage_full_path),
                                        );
                                        cleanup_staged_items(&staged_items);
                                        self.preserve_on_drop = true;
                                        return Err(format!(
                                            "Failed to open staged absent filtered directory {}: {}",
                                            target_path.display(),
                                            e
                                        ));
                                    }
                                    let staged_fd = unsafe { OwnedFd::from_raw_fd(staged_raw) };
                                    if let Err(e) = apply_fd_owner_and_mode(
                                        staged_fd.as_raw_fd(),
                                        st.st_uid,
                                        st.st_gid,
                                        st.st_mode,
                                    ) {
                                        drop(staged_fd);
                                        let stage_full_path = parent.join(&stage_dir_name);
                                        cleanup_private_stage_dir_with_path(
                                            parent_fd.as_raw_fd(),
                                            &stage_dir_name,
                                            stage_dir_fd.as_raw_fd(),
                                            stage_dir_dev,
                                            stage_dir_ino,
                                            Some(&stage_full_path),
                                        );
                                        cleanup_staged_items(&staged_items);
                                        self.preserve_on_drop = true;
                                        return Err(format!(
                                            "Failed to apply metadata on staged absent filtered directory {}: {}",
                                            target_path.display(),
                                            e
                                        ));
                                    }
                                    absent_staged_targets.insert(target_path.clone());
                                    staged_items.push(StagedRuntimeItem {
                                        parent_fd,
                                        stage_dir_fd,
                                        stage_dir_name,
                                        stage_dir_dev,
                                        stage_dir_ino,
                                        target_path: target_path.clone(),
                                        target_name,
                                        is_dir: true,
                                    });
                                }
                            } else if is_dir {
                                if let Err(e) = verify_live_dir_depth_fd(
                                    parent_fd.as_raw_fd(),
                                    &target_name,
                                    target_path,
                                    RuntimeFilter::None,
                                ) {
                                    cleanup_staged_items(&staged_items);
                                    self.preserve_on_drop = true;
                                    return Err(e);
                                }
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => {
                            cleanup_staged_items(&staged_items);
                            self.preserve_on_drop = true;
                            return Err(format!("Failed to stat {}: {}", target_path.display(), e));
                        }
                    }
                }
                RuntimeSnapshotEntry::File {
                    target_path,
                    backup_path,
                    mode,
                    uid,
                    gid,
                } => {
                    let parent_fd =
                        match open_dir_chain_nofollow(parent, self.fs_root.as_deref(), true) {
                            Ok(fd) => fd,
                            Err(e) => {
                                cleanup_staged_items(&staged_items);
                                self.preserve_on_drop = true;
                                return Err(e);
                            }
                        };
                    let meta = match std::fs::metadata(backup_path) {
                        Ok(m) => m,
                        Err(e) => {
                            cleanup_staged_items(&staged_items);
                            self.preserve_on_drop = true;
                            return Err(format!(
                                "Failed to stat backup file {}: {}",
                                backup_path.display(),
                                e
                            ));
                        }
                    };
                    let (stage_dir_name, stage_dir_fd, stage_dir_dev, stage_dir_ino) =
                        match create_private_stage_dir(parent_fd.as_raw_fd(), "af-rt-file") {
                            Ok(s) => s,
                            Err(e) => {
                                cleanup_staged_items(&staged_items);
                                self.preserve_on_drop = true;
                                return Err(e);
                            }
                        };
                    if let Err(e) = copy_file_to_dir_fd(
                        backup_path,
                        stage_dir_fd.as_raw_fd(),
                        OsStr::new("staged"),
                        &meta,
                        Some((*mode, *uid, *gid)),
                    ) {
                        let stage_full_path = parent.join(&stage_dir_name);
                        cleanup_private_stage_dir_with_path(
                            parent_fd.as_raw_fd(),
                            &stage_dir_name,
                            stage_dir_fd.as_raw_fd(),
                            stage_dir_dev,
                            stage_dir_ino,
                            Some(&stage_full_path),
                        );
                        cleanup_staged_items(&staged_items);
                        self.preserve_on_drop = true;
                        return Err(format!(
                            "Failed to stage restored file {}: {}",
                            target_path.display(),
                            e
                        ));
                    }
                    staged_items.push(StagedRuntimeItem {
                        parent_fd,
                        stage_dir_fd,
                        stage_dir_name,
                        stage_dir_dev,
                        stage_dir_ino,
                        target_path: target_path.clone(),
                        target_name,
                        is_dir: false,
                    });
                }
                RuntimeSnapshotEntry::Symlink {
                    target_path,
                    link_target,
                } => {
                    let parent_fd =
                        match open_dir_chain_nofollow(parent, self.fs_root.as_deref(), true) {
                            Ok(fd) => fd,
                            Err(e) => {
                                cleanup_staged_items(&staged_items);
                                self.preserve_on_drop = true;
                                return Err(e);
                            }
                        };
                    let (stage_dir_name, stage_dir_fd, stage_dir_dev, stage_dir_ino) =
                        match create_private_stage_dir(parent_fd.as_raw_fd(), "af-rt-sym") {
                            Ok(s) => s,
                            Err(e) => {
                                cleanup_staged_items(&staged_items);
                                self.preserve_on_drop = true;
                                return Err(e);
                            }
                        };
                    let c_link = match cstr_from_os(link_target.as_os_str()) {
                        Ok(c) => c,
                        Err(e) => {
                            let stage_full_path = parent.join(&stage_dir_name);
                            cleanup_private_stage_dir_with_path(
                                parent_fd.as_raw_fd(),
                                &stage_dir_name,
                                stage_dir_fd.as_raw_fd(),
                                stage_dir_dev,
                                stage_dir_ino,
                                Some(&stage_full_path),
                            );
                            cleanup_staged_items(&staged_items);
                            self.preserve_on_drop = true;
                            return Err(e);
                        }
                    };
                    let c_staged = CString::new("staged").expect("static name has no NUL");
                    if unsafe {
                        libc::symlinkat(
                            c_link.as_ptr(),
                            stage_dir_fd.as_raw_fd(),
                            c_staged.as_ptr(),
                        )
                    } != 0
                    {
                        let e = std::io::Error::last_os_error();
                        let stage_full_path = parent.join(&stage_dir_name);
                        cleanup_private_stage_dir_with_path(
                            parent_fd.as_raw_fd(),
                            &stage_dir_name,
                            stage_dir_fd.as_raw_fd(),
                            stage_dir_dev,
                            stage_dir_ino,
                            Some(&stage_full_path),
                        );
                        cleanup_staged_items(&staged_items);
                        self.preserve_on_drop = true;
                        return Err(format!(
                            "Failed to create symlink {}: {}",
                            target_path.display(),
                            e
                        ));
                    }
                    staged_items.push(StagedRuntimeItem {
                        parent_fd,
                        stage_dir_fd,
                        stage_dir_name,
                        stage_dir_dev,
                        stage_dir_ino,
                        target_path: target_path.clone(),
                        target_name,
                        is_dir: false,
                    });
                }
                RuntimeSnapshotEntry::Directory {
                    target_path,
                    backup_path,
                    mode,
                    uid,
                    gid,
                } => {
                    let parent_fd =
                        match open_dir_chain_nofollow(parent, self.fs_root.as_deref(), true) {
                            Ok(fd) => fd,
                            Err(e) => {
                                cleanup_staged_items(&staged_items);
                                self.preserve_on_drop = true;
                                return Err(e);
                            }
                        };
                    let filter = RuntimeFilter::for_target(
                        &self.package_id,
                        target_path,
                        self.fs_root.as_deref(),
                    );
                    // Pre-check live directory depth before staging or swapping so a planted
                    // deep chain fails cleanly before any live mutation occurs.
                    if let Err(e) = verify_live_dir_depth_fd(
                        parent_fd.as_raw_fd(),
                        &target_name,
                        target_path,
                        filter,
                    ) {
                        cleanup_staged_items(&staged_items);
                        self.preserve_on_drop = true;
                        return Err(e);
                    }
                    let prefix = format!("{}.af-rt-stage", target_name.to_string_lossy());
                    let (stage_dir_name, stage_dir_fd, stage_dir_dev, stage_dir_ino) =
                        match create_private_stage_dir(parent_fd.as_raw_fd(), &prefix) {
                            Ok(s) => s,
                            Err(e) => {
                                cleanup_staged_items(&staged_items);
                                self.preserve_on_drop = true;
                                return Err(e);
                            }
                        };
                    let stage_full_path = parent.join(&stage_dir_name);
                    let staged_dir_fd = match copy_dir_recursive_at(
                        backup_path,
                        stage_dir_fd.as_raw_fd(),
                        OsStr::new("staged"),
                        backup_path,
                        None,
                        RuntimeFilter::None,
                        None,
                        false,
                        0,
                    ) {
                        Ok(fd) => fd,
                        Err(e) => {
                            cleanup_private_stage_dir_with_path(
                                parent_fd.as_raw_fd(),
                                &stage_dir_name,
                                stage_dir_fd.as_raw_fd(),
                                stage_dir_dev,
                                stage_dir_ino,
                                Some(&stage_full_path),
                            );
                            cleanup_staged_items(&staged_items);
                            self.preserve_on_drop = true;
                            return Err(format!(
                                "Failed to stage restored directory {}: {}",
                                target_path.display(),
                                e
                            ));
                        }
                    };
                    if let Err(e) = copy_live_receipts_to_stage_fd(
                        parent_fd.as_raw_fd(),
                        &target_name,
                        staged_dir_fd.as_raw_fd(),
                        filter,
                    ) {
                        drop(staged_dir_fd);
                        cleanup_private_stage_dir_with_path(
                            parent_fd.as_raw_fd(),
                            &stage_dir_name,
                            stage_dir_fd.as_raw_fd(),
                            stage_dir_dev,
                            stage_dir_ino,
                            Some(&stage_full_path),
                        );
                        cleanup_staged_items(&staged_items);
                        self.preserve_on_drop = true;
                        return Err(format!(
                            "Failed to preserve live receipts into stage {}: {}",
                            target_path.display(),
                            e
                        ));
                    }
                    if let Err(e) =
                        apply_fd_owner_and_mode(staged_dir_fd.as_raw_fd(), *uid, *gid, *mode)
                    {
                        drop(staged_dir_fd);
                        cleanup_private_stage_dir_with_path(
                            parent_fd.as_raw_fd(),
                            &stage_dir_name,
                            stage_dir_fd.as_raw_fd(),
                            stage_dir_dev,
                            stage_dir_ino,
                            Some(&stage_full_path),
                        );
                        cleanup_staged_items(&staged_items);
                        self.preserve_on_drop = true;
                        return Err(format!(
                            "Failed to apply owner/mode on staged directory {}: {}",
                            target_path.display(),
                            e
                        ));
                    }
                    drop(staged_dir_fd);
                    staged_items.push(StagedRuntimeItem {
                        parent_fd,
                        stage_dir_fd,
                        stage_dir_name,
                        stage_dir_dev,
                        stage_dir_ino,
                        target_path: target_path.clone(),
                        target_name,
                        is_dir: true,
                    });
                }
            }
        }

        // Phase 2 (Commit Runtime Swaps & Absent Removals — strictly fd-relative!)
        let mut committed_swaps: Vec<CommittedRuntimeSwap> = Vec::new();
        let mut swap_err: Option<String> = None;

        let mut staged = staged_items.into_iter();
        for item in staged.by_ref() {
            #[cfg(test)]
            {
                if let Ok(guard) = RESTORE_BEFORE_STAGE_SWAP_HOOK.lock() {
                    if let Some(hook) = guard.as_ref() {
                        hook(&item.target_path, &item.stage_dir_name, &item.target_name);
                    }
                }
            }
            let target_before = entry_id(item.parent_fd.as_raw_fd(), &item.target_name);
            let had_target = match renameat_fd(
                item.parent_fd.as_raw_fd(),
                &item.target_name,
                item.stage_dir_fd.as_raw_fd(),
                OsStr::new("old"),
            ) {
                Ok(()) => true,
                Err(e)
                    if e.kind() == std::io::ErrorKind::NotFound
                        && matches!(target_before, Ok(None)) =>
                {
                    false
                }
                Err(e) => {
                    let stage_full_path = item
                        .target_path
                        .parent()
                        .unwrap_or_else(|| Path::new("/"))
                        .join(&item.stage_dir_name);
                    // Only clean up the stage when the live tree is certainly still in place. The
                    // listing shows an entry that a stale lookup would hide.
                    let old_absent = read_dir_names_at(item.stage_dir_fd.as_raw_fd())
                        .is_ok_and(|names| !names.iter().any(|name| name == "old"));
                    let target_now = entry_id(item.parent_fd.as_raw_fd(), &item.target_name);
                    let never_moved = matches!(target_now, Ok(Some(_)))
                        || matches!((&target_before, &target_now), (Ok(None), Ok(None)));
                    if !(old_absent && never_moved) {
                        swap_err = Some(format!(
                            "Incomplete restore: moving {} aside reported an error ({e}), but its data may have moved to {}; nothing there was deleted",
                            item.target_path.display(),
                            stage_full_path.join("old").display()
                        ));
                        break;
                    }
                    cleanup_private_stage_dir_with_path(
                        item.parent_fd.as_raw_fd(),
                        &item.stage_dir_name,
                        item.stage_dir_fd.as_raw_fd(),
                        item.stage_dir_dev,
                        item.stage_dir_ino,
                        Some(&stage_full_path),
                    );
                    swap_err = Some(format!(
                        "Failed to move old {} aside: {}",
                        item.target_path.display(),
                        e
                    ));
                    break;
                }
            };
            #[cfg(test)]
            {
                if let Ok(guard) = RESTORE_BEFORE_SWAP_IN_HOOK.lock() {
                    if let Some(hook) = guard.as_ref() {
                        hook(&item.target_path, &item.stage_dir_name, &item.target_name);
                    }
                }
            }
            if let Err(e) = renameat_fd(
                item.stage_dir_fd.as_raw_fd(),
                OsStr::new("staged"),
                item.parent_fd.as_raw_fd(),
                &item.target_name,
            ) {
                if had_target {
                    if let Err(revert_err) = renameat_fd(
                        item.stage_dir_fd.as_raw_fd(),
                        OsStr::new("old"),
                        item.parent_fd.as_raw_fd(),
                        &item.target_name,
                    ) {
                        // Double failure: never delete stage/old! Only drop staged and preserve
                        // stage/old so operator and non-snapshotted bulk payloads survive intact.
                        let _ = rmtree_at(
                            item.stage_dir_fd.as_raw_fd(),
                            OsStr::new("staged"),
                            Some(item.stage_dir_dev),
                            0,
                        );
                        let preserved_old = item
                            .target_path
                            .parent()
                            .unwrap_or_else(|| Path::new("/"))
                            .join(&item.stage_dir_name)
                            .join("old");
                        swap_err = Some(format!(
                            "Incomplete restore: failed to move staged entry into {} ({e}) and failed to restore previous tree ({revert_err}); pre-restore data preserved at {}",
                            item.target_path.display(),
                            preserved_old.display()
                        ));
                        break;
                    }
                }
                let stage_full_path = item
                    .target_path
                    .parent()
                    .unwrap_or_else(|| Path::new("/"))
                    .join(&item.stage_dir_name);
                cleanup_private_stage_dir_with_path(
                    item.parent_fd.as_raw_fd(),
                    &item.stage_dir_name,
                    item.stage_dir_fd.as_raw_fd(),
                    item.stage_dir_dev,
                    item.stage_dir_ino,
                    Some(&stage_full_path),
                );
                swap_err = Some(format!(
                    "Failed to move staged entry into {}: {}",
                    item.target_path.display(),
                    e
                ));
                break;
            }
            let old_path = had_target.then(|| {
                item.target_path
                    .parent()
                    .unwrap_or_else(|| Path::new("/"))
                    .join(&item.stage_dir_name)
                    .join("old")
            });
            let mut committed = CommittedRuntimeSwap {
                parent_fd: item.parent_fd,
                stage_dir_fd: item.stage_dir_fd,
                stage_dir_name: item.stage_dir_name,
                stage_dir_dev: item.stage_dir_dev,
                stage_dir_ino: item.stage_dir_ino,
                target_name: item.target_name,
                had_target,
                swap: CommittedSwap {
                    target_path: item.target_path,
                    old_path,
                    retained: Vec::new(),
                },
            };
            #[cfg(test)]
            {
                if let Ok(guard) = RESTORE_BEFORE_RETAIN_HOOK.lock() {
                    if let Some(hook) = guard.as_ref() {
                        hook(
                            &committed.swap.target_path,
                            &committed.stage_dir_name,
                            &committed.target_name,
                        );
                    }
                }
            }
            if item.is_dir {
                let filter = RuntimeFilter::for_target(
                    &self.package_id,
                    &committed.swap.target_path,
                    self.fs_root.as_deref(),
                );
                let old_is_dir = if filter != RuntimeFilter::None && committed.had_target {
                    fstatat_nofollow(committed.stage_dir_fd.as_raw_fd(), OsStr::new("old"))
                        .map(|st| (st.st_mode & libc::S_IFMT) == libc::S_IFDIR)
                } else {
                    Ok(false)
                };
                if let Err(e) = &old_is_dir {
                    swap_err = Some(format!(
                        "Failed to inspect the pre-restore tree for retaining runtime payloads: {e}"
                    ));
                } else if matches!(old_is_dir, Ok(true)) {
                    match (
                        open_subdir_nofollow_io(
                            committed.stage_dir_fd.as_raw_fd(),
                            Path::new("old"),
                        ),
                        open_subdir_nofollow_io(
                            committed.parent_fd.as_raw_fd(),
                            Path::new(&committed.target_name),
                        ),
                    ) {
                        (Ok(old_root_fd), Ok(target_root_fd)) => {
                            if let Err(error) = committed.swap.retain_exclusions_fd(
                                old_root_fd.as_raw_fd(),
                                target_root_fd.as_raw_fd(),
                                filter,
                            ) {
                                swap_err =
                                    Some(format!("Failed to retain runtime payloads: {error}"));
                            }
                        }
                        (Err(e), _) | (_, Err(e)) => {
                            swap_err = Some(format!(
                                "Failed to open directories for retaining runtime payloads: {e}"
                            ));
                        }
                    }
                }
            }
            committed_swaps.push(committed);
            if swap_err.is_some() {
                break;
            }
        }

        if let Some(err) = swap_err {
            cleanup_staged_items(staged.as_slice());
            let mut revert_errors = Vec::new();
            for swap in committed_swaps.into_iter().rev() {
                if let Err(error) = swap.revert() {
                    tracing::error!(%error, "Runtime swap rollback failed");
                    revert_errors.push(error.to_string());
                }
            }
            self.preserve_on_drop = true;
            let full_err = if revert_errors.is_empty() {
                err
            } else {
                format!(
                    "{err}; rollback of earlier runtime swaps incomplete: {}",
                    revert_errors.join("; ")
                )
            };
            return Err(full_err);
        }

        let mut absent_parked: Vec<ParkedAbsentEntry> = Vec::new();
        let mut absent_err: Option<String> = None;
        for entry in &self.entries {
            if let RuntimeSnapshotEntry::Absent { target_path, .. } = entry {
                if absent_staged_targets.contains(target_path) {
                    continue;
                }
                let (Some(parent), Some(fname)) = (target_path.parent(), target_path.file_name())
                else {
                    continue;
                };
                let parent_fd =
                    match open_dir_chain_nofollow_io(parent, self.fs_root.as_deref(), false) {
                        Ok(fd) => fd,
                        Err(OpenDirError::NotFound(_)) => continue,
                        Err(err) => {
                            absent_err = Some(err.into_message());
                            break;
                        }
                    };
                match fstatat_nofollow(parent_fd.as_raw_fd(), fname) {
                    Ok(_) => {
                        let prefix = format!("{}.af-rt-abs", fname.to_string_lossy());
                        match create_private_stage_dir(parent_fd.as_raw_fd(), &prefix) {
                            Ok((stage_dir_name, stage_dir_fd, stage_dir_dev, stage_dir_ino)) => {
                                match renameat_fd(
                                    parent_fd.as_raw_fd(),
                                    fname,
                                    stage_dir_fd.as_raw_fd(),
                                    OsStr::new("parked"),
                                ) {
                                    Ok(()) => {
                                        absent_parked.push(ParkedAbsentEntry {
                                            parent_fd,
                                            stage_dir_fd,
                                            stage_dir_name,
                                            stage_dir_dev,
                                            stage_dir_ino,
                                            target_path: target_path.clone(),
                                            target_name: fname.to_os_string(),
                                        });
                                    }
                                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                                        let stage_full_path = parent.join(&stage_dir_name);
                                        cleanup_private_stage_dir_with_path(
                                            parent_fd.as_raw_fd(),
                                            &stage_dir_name,
                                            stage_dir_fd.as_raw_fd(),
                                            stage_dir_dev,
                                            stage_dir_ino,
                                            Some(&stage_full_path),
                                        );
                                    }
                                    Err(e) => {
                                        let stage_full_path = parent.join(&stage_dir_name);
                                        cleanup_private_stage_dir_with_path(
                                            parent_fd.as_raw_fd(),
                                            &stage_dir_name,
                                            stage_dir_fd.as_raw_fd(),
                                            stage_dir_dev,
                                            stage_dir_ino,
                                            Some(&stage_full_path),
                                        );
                                        absent_err = Some(format!(
                                            "Failed to remove absent runtime target {}: {}",
                                            target_path.display(),
                                            e
                                        ));
                                        break;
                                    }
                                }
                            }
                            Err(e) => {
                                absent_err = Some(format!(
                                    "Failed to remove absent runtime target {}: {}",
                                    target_path.display(),
                                    e
                                ));
                                break;
                            }
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        absent_err = Some(format!(
                            "Failed to stat absent runtime target {}: {}",
                            target_path.display(),
                            e
                        ));
                        break;
                    }
                }
            }
        }

        if let Some(err) = absent_err {
            let mut revert_errors = Vec::new();
            for parked in absent_parked.into_iter().rev() {
                if let Err(error) = parked.revert() {
                    tracing::error!(%error, "Parked absent rollback failed");
                    revert_errors.push(error.to_string());
                }
            }
            for swap in committed_swaps.into_iter().rev() {
                if let Err(error) = swap.revert() {
                    tracing::error!(%error, "Runtime swap rollback failed");
                    revert_errors.push(error.to_string());
                }
            }
            self.preserve_on_drop = true;
            let full_err = if revert_errors.is_empty() {
                err
            } else {
                format!(
                    "{err}; rollback of earlier runtime swaps incomplete: {}",
                    revert_errors.join("; ")
                )
            };
            return Err(full_err);
        }

        for parked in absent_parked {
            parked.finish_cleanup();
        }

        for swap in committed_swaps {
            swap.finish_cleanup();
        }

        // Clean up <target_path>.af-backup.* sibling directories strictly via dir_fd
        for entry in &self.entries {
            let target_path = match entry {
                RuntimeSnapshotEntry::Absent { target_path, .. } => target_path,
                RuntimeSnapshotEntry::File { target_path, .. } => target_path,
                RuntimeSnapshotEntry::Symlink { target_path, .. } => target_path,
                RuntimeSnapshotEntry::Directory { target_path, .. } => target_path,
            };
            if let (Some(parent), Some(fname)) = (target_path.parent(), target_path.file_name()) {
                let Ok(parent_fd) =
                    open_dir_chain_nofollow_io(parent, self.fs_root.as_deref(), false)
                else {
                    continue;
                };
                let Ok(parent_st) = fstat_fd(parent_fd.as_raw_fd()) else {
                    continue;
                };
                let prefix = format!("{}.af-backup.", fname.to_string_lossy());
                if let Ok(names) = read_dir_names_at(parent_fd.as_raw_fd()) {
                    for name in names {
                        if !name.to_string_lossy().starts_with(&prefix) {
                            continue;
                        }
                        let Ok(st) = fstatat_nofollow(parent_fd.as_raw_fd(), &name) else {
                            continue;
                        };
                        if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
                            continue;
                        }
                        let Ok(c_name) = cstr_from_os(&name) else {
                            continue;
                        };
                        let b_raw = unsafe {
                            libc::openat(
                                parent_fd.as_raw_fd(),
                                c_name.as_ptr(),
                                libc::O_RDONLY
                                    | libc::O_DIRECTORY
                                    | libc::O_NOFOLLOW
                                    | libc::O_CLOEXEC,
                            )
                        };
                        if b_raw < 0 {
                            continue;
                        }
                        let b_fd = unsafe { OwnedFd::from_raw_fd(b_raw) };
                        let c_owner =
                            CString::new(".af-archive-owner").expect("static name has no NUL");
                        let o_raw = unsafe {
                            libc::openat(
                                b_fd.as_raw_fd(),
                                c_owner.as_ptr(),
                                libc::O_RDONLY
                                    | libc::O_NOFOLLOW
                                    | libc::O_NONBLOCK
                                    | libc::O_CLOEXEC,
                            )
                        };
                        if o_raw < 0 {
                            continue;
                        }
                        let mut owner_file = unsafe { std::fs::File::from_raw_fd(o_raw) };
                        if !owner_file
                            .metadata()
                            .is_ok_and(|m| m.is_file() && m.len() <= 4096)
                        {
                            continue;
                        }
                        let mut owner = String::new();
                        if std::io::Read::read_to_string(&mut owner_file, &mut owner).is_ok()
                            && owner.trim() == self.package_id
                        {
                            drop(owner_file);
                            drop(b_fd);
                            // Note: if a backup sibling is itself a separate mount or btrfs
                            // subvolume (different st_dev from parent), rmtree_at refuses with
                            // EXDEV and leaves it intact with a warning rather than crossing mounts.
                            if let Err(err) =
                                rmtree_at(parent_fd.as_raw_fd(), &name, Some(parent_st.st_dev), 0)
                            {
                                tracing::warn!(
                                    path = %parent.join(&name).display(),
                                    %err,
                                    "Refused or failed to remove archive backup sibling directory (e.g. separate mount or btrfs subvolume)"
                                );
                            }
                        }
                    }
                }
            }
        }

        // Phase 3 (Commit Embedded Receipts — ONLY reached after 100% of runtime targets succeeded!)
        for entry in &self.entries {
            if let RuntimeSnapshotEntry::Directory { target_path, .. } = entry {
                remove_untracked_receipt_files_fd(
                    target_path,
                    self.fs_root.as_deref(),
                    &self.embedded_receipts,
                    RuntimeFilter::for_target(
                        &self.package_id,
                        target_path,
                        self.fs_root.as_deref(),
                    ),
                );
            }
        }
        restore_embedded_receipts(&self.embedded_receipts)?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, FileExt, MetadataExt, PermissionsExt};
    use std::time::{Duration, Instant};

    const BULK: RuntimeFilter = RuntimeFilter::BulkPayload(&["env", "frontend/node_modules"]);

    struct TempTree(PathBuf);

    impl TempTree {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("af-rt-snap-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn write(&self, rel: &str, data: &[u8]) -> PathBuf {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, data).unwrap();
            path
        }

        fn dir_fd(&self) -> OwnedFd {
            open_dir_chain_nofollow(&self.0, None, false).unwrap()
        }

        /// Copies `src` to `name` with the current code.
        fn copy_tree(
            &self,
            src: &Path,
            name: &str,
            filter: RuntimeFilter,
            budget: &mut SnapshotBudget,
        ) -> Result<Vec<FileSnapshot>, String> {
            let mut receipts = Vec::new();
            copy_dir_recursive_at(
                src,
                self.dir_fd().as_raw_fd(),
                OsStr::new(name),
                src,
                Some(&mut receipts),
                filter,
                Some(budget),
                true,
                0,
            )?;
            Ok(receipts)
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            force_remove_backup_tree(&self.0);
        }
    }

    /// Bytes without a run of zeros.
    fn noise(len: usize) -> Vec<u8> {
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 32) as u8 | 1
            })
            .collect()
    }

    fn chmod(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn stat_calls<T>(run: impl FnOnce() -> T) -> (T, usize) {
        let before = STAT_CALLS.get();
        let result = run();
        (result, STAT_CALLS.get() - before)
    }

    fn reports_entry_types(dir: &TempTree) -> bool {
        dir.write("probe/file", b"");
        let entries = read_dir_entries_at(dir.dir_fd().as_raw_fd()).unwrap();
        entries
            .iter()
            .all(|(_, d_type)| *d_type != libc::DT_UNKNOWN)
    }

    /// Everything a copy has to preserve, by path.
    fn describe(root: &Path) -> std::collections::BTreeMap<PathBuf, (u32, u32, u32, Vec<u8>)> {
        let mut found = std::collections::BTreeMap::new();
        let mut pending = vec![PathBuf::new()];
        while let Some(rel) = pending.pop() {
            // Joining an empty path would add a slash, which only a directory can have.
            let path = if rel.as_os_str().is_empty() {
                root.to_path_buf()
            } else {
                root.join(&rel)
            };
            let meta = std::fs::symlink_metadata(&path).unwrap();
            let content = if meta.is_symlink() {
                std::fs::read_link(&path)
                    .unwrap()
                    .into_os_string()
                    .into_vec()
            } else if meta.is_dir() {
                for entry in std::fs::read_dir(&path).unwrap() {
                    pending.push(rel.join(entry.unwrap().file_name()));
                }
                Vec::new()
            } else {
                std::fs::read(&path).unwrap()
            };
            found.insert(rel, (meta.mode(), meta.uid(), meta.gid(), content));
        }
        found
    }

    fn sorted(mut receipts: Vec<FileSnapshot>) -> Vec<FileSnapshot> {
        receipts.sort_by(|a, b| a.path.cmp(&b.path));
        receipts
    }

    #[test]
    fn names_of_any_length_become_c_strings_and_nul_is_rejected() {
        for len in [0, 1, 254, 255, 256, 257, 5000] {
            let name = OsString::from_vec(vec![b'n'; len]);
            let seen = with_cstr_os(&name, |c_str| c_str.to_bytes().to_vec()).unwrap();
            assert_eq!(seen, name.as_bytes());
        }
        let dir = TempTree::new();
        let dir_fd = dir.dir_fd();
        for len in [3, 255, 300] {
            let mut bytes = vec![b'n'; len];
            bytes[1] = 0;
            let name = OsString::from_vec(bytes);
            assert!(with_cstr_os(&name, |_| ()).is_err());
            for err in [
                fstatat_nofollow(dir_fd.as_raw_fd(), &name).map(drop),
                unlinkat_fd(dir_fd.as_raw_fd(), &name, false),
                fchownat_nofollow(dir_fd.as_raw_fd(), &name, 0, 0),
                readlinkat_fd(dir_fd.as_raw_fd(), &name).map(drop),
                open_subdir_at(dir_fd.as_raw_fd(), &name).map(drop),
                open_file_at(dir_fd.as_raw_fd(), &name).map(drop),
                create_file_at(dir_fd.as_raw_fd(), &name).map(drop),
            ] {
                assert_eq!(err.unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
            }
        }
        // The longest name a filesystem accepts works, and one byte more is its error to report.
        let longest = "n".repeat(255);
        dir.write(&longest, b"x");
        assert!(fstatat_nofollow(dir_fd.as_raw_fd(), OsStr::new(&longest)).is_ok());
        let too_long = OsString::from("n".repeat(256));
        assert_eq!(
            fstatat_nofollow(dir_fd.as_raw_fd(), &too_long)
                .unwrap_err()
                .raw_os_error(),
            Some(libc::ENAMETOOLONG)
        );
    }

    #[test]
    fn excluded_and_plain_files_are_not_looked_up() {
        let dir = TempTree::new();
        if !reports_entry_types(&dir) {
            return;
        }
        for i in 0..300 {
            dir.write(&format!("app/env/lib/{i}/module.py"), b"excluded");
            dir.write(
                &format!("app/frontend/node_modules/{i}/index.js"),
                b"excluded",
            );
            dir.write(&format!("blobs/data/{i:040x}"), b"excluded");
        }
        dir.write("app/frontend/index.html", b"kept");
        dir.write("app/.af-version", b"1.0");
        dir.write("blobs/data/gokapi.sqlite", b"kept");
        let app = dir.0.join("app");
        let mut budget = SnapshotBudget::new(1 << 30);

        let (receipts, calls) =
            stat_calls(|| dir.copy_tree(&app, "copy", BULK, &mut budget).unwrap());
        // Only the receipt is looked up, because its size is charged before it is read.
        assert_eq!((receipts.len(), calls), (1, 1));
        let copied: Vec<PathBuf> = describe(&dir.0.join("copy")).into_keys().collect();
        assert_eq!(
            copied,
            ["", "frontend", "frontend/index.html"].map(PathBuf::from)
        );
        // Nothing excluded was charged either.
        assert_eq!(budget.remaining(), (1 << 30) - 4 - 3);

        let blobs = dir.0.join("blobs");
        let (_, calls) = stat_calls(|| {
            dir.copy_tree(&blobs, "db", RuntimeFilter::Gokapi, &mut budget)
                .unwrap()
        });
        assert_eq!(calls, 0);
        let copied: Vec<PathBuf> = describe(&dir.0.join("db")).into_keys().collect();
        assert_eq!(
            copied,
            ["", "data", "data/gokapi.sqlite"].map(PathBuf::from)
        );

        let dir_fd = dir.dir_fd();
        let name = OsStr::new("app");
        let (_, calls) = stat_calls(|| {
            verify_live_dir_depth_fd(dir_fd.as_raw_fd(), name, &app, RuntimeFilter::None).unwrap();
            remove_untracked_receipt_files_fd(&app, None, &receipts, BULK);
            let stage_fd = open_subdir_at(dir_fd.as_raw_fd(), OsStr::new("copy")).unwrap();
            copy_live_receipts_to_stage_fd(dir_fd.as_raw_fd(), name, stage_fd.as_raw_fd(), BULK)
                .unwrap();
        });
        assert_eq!(calls, 0);
        // The recorded receipt stays, and is carried over to the stage.
        assert!(app.join(".af-version").exists());
        assert_eq!(
            std::fs::read(dir.0.join("copy/.af-version")).unwrap(),
            b"1.0"
        );
        remove_untracked_receipt_files_fd(&app, None, &[], BULK);
        assert!(!app.join(".af-version").exists());
    }

    /// A tree with every kind of entry that a package can leave behind.
    fn messy_tree(dir: &TempTree) -> PathBuf {
        let root = dir.0.join("src");
        for (i, len) in [0, 1, 511, 4096, 65_536, 65_537, 131_073, 3_000_000]
            .into_iter()
            .enumerate()
        {
            dir.write(&format!("src/files/{i}"), &noise(len));
        }
        dir.write("src/files/zeros", &vec![0; 300_000]);
        dir.write("src/env/lib/big", &noise(10_000));
        dir.write("src/frontend/node_modules/x/index.js", b"excluded");
        dir.write("src/frontend/dist/node_modules/x.js", b"kept");
        dir.write("src/old.af-backup.1/data", b"skipped");
        dir.write("src/.af-version", b"1.2.3\n");
        dir.write("src/frontend/.af-components.json", b"{}");
        dir.write(&format!("src/files/{}", "n".repeat(255)), b"long");
        let odd = root.join("files").join(OsStr::from_bytes(b"\xff\xfe odd"));
        std::fs::write(odd, b"not UTF-8").unwrap();
        for (name, target) in [
            ("dangling", "/nonexistent/target"),
            ("loop", "loop"),
            ("to-dir", "files"),
            ("outside", "../../.."),
            ("long", &"t/".repeat(700)),
        ] {
            symlink(target, root.join(name)).unwrap();
        }
        std::fs::hard_link(root.join("files/3"), root.join("hard-link")).unwrap();
        let fifo = CString::new(root.join("fifo").as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        std::os::unix::net::UnixListener::bind(root.join("s")).unwrap();
        for (name, data) in [("tail", 0), ("middle", 1 << 20), ("only", usize::MAX)] {
            let file = std::fs::File::create(root.join(format!("sparse-{name}"))).unwrap();
            file.set_len(5 << 20).unwrap();
            if data != usize::MAX {
                file.write_all_at(&noise(200_000), data as u64).unwrap();
            }
        }
        if unsafe { libc::geteuid() } == 0 {
            for (name, uid, gid) in [("files/1", 1234, 2345), ("dangling", 3456, 4567)] {
                std::os::unix::fs::lchown(root.join(name), Some(uid), Some(gid)).unwrap();
            }
        }
        chmod(&root.join("files/2"), 0o400);
        chmod(&root.join("files/4"), 0o6755);
        chmod(&root.join("frontend"), 0o2750);
        chmod(&root.join("frontend/dist"), 0o555);
        root
    }

    #[test]
    fn copies_the_same_tree_as_before() {
        let dir = TempTree::new();
        let src = messy_tree(&dir);
        for (i, filter) in [RuntimeFilter::None, BULK, RuntimeFilter::Calibre]
            .into_iter()
            .enumerate()
        {
            let mut old_budget = SnapshotBudget::new(1 << 30);
            let mut old_receipts = Vec::new();
            before::copy_dir_recursive_at(
                &src,
                dir.dir_fd().as_raw_fd(),
                OsStr::new(&format!("old{i}")),
                &src,
                Some(&mut old_receipts),
                filter,
                Some(&mut old_budget),
                true,
                0,
            )
            .unwrap();
            let mut budget = SnapshotBudget::new(1 << 30);
            let receipts = dir
                .copy_tree(&src, &format!("new{i}"), filter, &mut budget)
                .unwrap();
            let copy = describe(&dir.0.join(format!("new{i}")));
            assert!(copy == describe(&dir.0.join(format!("old{i}"))));
            assert!(copy.len() > 5);
            assert_eq!(sorted(receipts), sorted(old_receipts));
            assert_eq!(budget.remaining(), old_budget.remaining());
        }
    }

    #[test]
    fn entries_of_unknown_or_changed_type_are_checked() {
        let dir = TempTree::new();
        let src = messy_tree(&dir);
        let src_fd = open_dir_chain_nofollow(&src, None, false).unwrap();
        let copy = |name: &str, d_type: u8, filter: RuntimeFilter, to: &str| {
            std::fs::create_dir(dir.0.join(to)).unwrap();
            let dst_fd = open_dir_chain_nofollow(&dir.0.join(to), None, false).unwrap();
            TreeCopy {
                root: &src,
                rel: PathBuf::from(name),
                src: src.join(name),
                embedded_receipts: None,
                filter,
                budget: None,
                phase: DepthErrorPhase::Precheck,
                ctx: CopyContext::new(),
            }
            .copy_entry_at(
                src_fd.as_raw_fd(),
                OsStr::new(name),
                d_type,
                dst_fd.as_raw_fd(),
                0,
            )
        };
        // A filesystem that does not report the type.
        for name in ["frontend", "hard-link", "dangling", "sparse-middle"] {
            let to = format!("unknown-{name}");
            copy(name, libc::DT_UNKNOWN, RuntimeFilter::None, &to).unwrap();
            assert!(describe(&dir.0.join(to).join(name)) == describe(&src.join(name)));
        }
        copy("frontend", libc::DT_UNKNOWN, BULK, "unknown-frontend-bulk").unwrap();
        let filtered_frontend: Vec<PathBuf> =
            describe(&dir.0.join("unknown-frontend-bulk/frontend"))
                .into_keys()
                .collect();
        assert!(!filtered_frontend
            .iter()
            .any(|p| p.starts_with("node_modules")));
        assert!(filtered_frontend.contains(&PathBuf::from("dist/node_modules/x.js")));
        for name in ["fifo", "env"] {
            let to = format!("unknown-{name}");
            copy(name, libc::DT_UNKNOWN, BULK, &to).unwrap();
            assert_eq!(std::fs::read_dir(dir.0.join(to)).unwrap().count(), 0);
        }

        // An entry that was replaced after the directory was listed is never followed.
        for (i, (name, d_type, error)) in [
            ("to-dir", libc::DT_DIR, "Failed to open dir"),
            ("hard-link", libc::DT_DIR, "Failed to open dir"),
            ("to-dir", libc::DT_REG, "Failed to open"),
            ("dangling", libc::DT_REG, "Failed to open"),
            ("fifo", libc::DT_REG, "is no longer a regular file"),
            ("files", libc::DT_REG, "is no longer a regular file"),
            ("hard-link", libc::DT_LNK, "Failed to read symlink"),
        ]
        .into_iter()
        .enumerate()
        {
            let to = format!("changed-{i}");
            let err = copy(name, d_type, RuntimeFilter::None, &to).unwrap_err();
            assert!(err.contains(error), "{name}: {err}");
            assert_eq!(std::fs::read_dir(dir.0.join(to)).unwrap().count(), 0);
        }
    }

    #[test]
    fn dense_files_are_copied_exactly_with_and_without_copy_file_range() {
        let dir = TempTree::new();
        let dir_fd = dir.dir_fd();
        for len in [1, 131_072, 131_073, 5_000_000] {
            let data = noise(len);
            let src = std::fs::File::open(dir.write("src", &data)).unwrap();
            let meta = SourceMeta::from_stat(&fstat_fd(src.as_raw_fd()).unwrap());
            let mut in_user_space = CopyContext::new();
            in_user_space.no_copy_range_from = Some(meta.dev);
            for ctx in [&mut CopyContext::new(), &mut in_user_space] {
                ctx.no_reflink_from = Some(meta.dev);
                std::io::Seek::rewind(&mut &src).unwrap();
                // Force the dense path, whatever the filesystem allocated.
                let meta = SourceMeta {
                    blocks: (len as u64).div_ceil(512),
                    ..meta
                };
                let name = OsStr::new("dst");
                copy_open_file_to_dir_fd(
                    ctx,
                    &src,
                    Path::new("src"),
                    dir_fd.as_raw_fd(),
                    name,
                    &meta,
                    Some((0o640, meta.uid, meta.gid)),
                )
                .unwrap();
                let dst = dir.0.join("dst");
                assert!(std::fs::read(&dst).unwrap() == data);
                assert_eq!(std::fs::metadata(&dst).unwrap().mode() & 0o7777, 0o640);
                // An existing file is never written to.
                assert!(copy_open_file_to_dir_fd(
                    ctx,
                    &src,
                    Path::new("src"),
                    dir_fd.as_raw_fd(),
                    name,
                    &meta,
                    None,
                )
                .unwrap_err()
                .starts_with("Failed to create dst"));
                std::fs::remove_file(dst).unwrap();
            }
            assert_eq!(in_user_space.buffer.len(), COPY_BUFFER_SIZE);
        }
    }

    #[test]
    fn a_file_that_shrinks_keeps_the_length_it_was_checked_with() {
        let dir = TempTree::new();
        let src = std::fs::File::open(dir.write("src", b"short")).unwrap();
        let dst = std::fs::File::create(dir.0.join("dst")).unwrap();
        let dev = src.metadata().unwrap().dev();
        CopyContext::new()
            .copy_dense(&src, &dst, dev, 10_000)
            .unwrap();
        let mut expected = b"short".to_vec();
        expected.resize(10_000, 0);
        assert!(std::fs::read(dir.0.join("dst")).unwrap() == expected);
    }

    #[test]
    fn sparse_files_keep_their_holes() {
        let dir = TempTree::new();
        let path = dir.0.join("app/disk.img");
        std::fs::create_dir(dir.0.join("app")).unwrap();
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(64 << 20).unwrap();
        for offset in [0, 10 << 20, (40 << 20) + 123] {
            file.write_all_at(&noise(100_000), offset).unwrap();
        }
        file.sync_all().unwrap();
        let src = std::fs::metadata(&path).unwrap();
        if src.blocks() * 512 >= src.len() {
            return; // No sparse files here.
        }
        let mut budget = SnapshotBudget::new(1 << 30);
        dir.copy_tree(&dir.0.join("app"), "copy", RuntimeFilter::None, &mut budget)
            .unwrap();
        let copy = std::fs::File::open(dir.0.join("copy/disk.img")).unwrap();
        copy.sync_all().unwrap();
        assert!(
            std::fs::read(&path).unwrap() == std::fs::read(dir.0.join("copy/disk.img")).unwrap()
        );
        let copied = copy.metadata().unwrap();
        assert_eq!(copied.len(), 64 << 20);
        // At most one block more per piece of data than the source.
        assert!(copied.blocks() * 512 <= src.blocks() * 512 + 3 * 65_536);

        // Without SEEK_DATA, runs of zeros still become holes.
        let scanned = std::fs::File::create(dir.0.join("scanned")).unwrap();
        scanned.set_len(64 << 20).unwrap();
        CopyContext::new()
            .copy_range_sparse(&file_for_reading(&path), &scanned, 0, 64 << 20)
            .unwrap();
        scanned.sync_all().unwrap();
        assert!(std::fs::read(&path).unwrap() == std::fs::read(dir.0.join("scanned")).unwrap());
        assert!(scanned.metadata().unwrap().blocks() * 512 <= 7 * 65_536);
    }

    fn file_for_reading(path: &Path) -> std::fs::File {
        std::fs::File::open(path).unwrap()
    }

    #[test]
    fn free_space_is_asked_for_again_before_a_copy_is_refused() {
        let dir = TempTree::new();
        let dir_fd = dir.dir_fd();
        let mut ctx = CopyContext::new();
        ctx.cached_dst_avail = Some(1000);
        ctx.reserve_space(dir_fd.as_raw_fd(), 600).unwrap();
        assert_eq!(ctx.cached_dst_avail, Some(400));
        // 401 bytes do not fit in what is left of the old answer, but the disk has them.
        ctx.reserve_space(dir_fd.as_raw_fd(), 401).unwrap();
        let avail = ctx.cached_dst_avail.unwrap();
        assert!(avail > 400);
        let refused = ctx.reserve_space(dir_fd.as_raw_fd(), u64::MAX).unwrap_err();
        assert!(refused < u64::MAX);

        let src = file_for_reading(&dir.write("src", b"data"));
        let mut meta = SourceMeta::from_stat(&fstat_fd(src.as_raw_fd()).unwrap());
        meta.blocks = u64::MAX / 512;
        let err = copy_open_file_to_dir_fd(
            &mut ctx,
            &src,
            Path::new("/app/src"),
            dir_fd.as_raw_fd(),
            OsStr::new("dst"),
            &meta,
            None,
        )
        .unwrap_err();
        assert!(err.starts_with("Insufficient disk space to snapshot /app/src: need "));
        assert!(!dir.0.join("dst").exists());
    }

    #[test]
    fn a_full_disk_stops_the_copy() {
        const FORCE: &str = "AETHERFLOW_TEST_FORCE_DISK_FULL";
        const CHILD: &str = "AF_TEST_FULL_DISK_CHILD";
        if std::env::var_os(CHILD).is_none() {
            // The variable applies to the whole process, so other tests must not see it.
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "package_lifecycle::runtime_snapshot::tests::a_full_disk_stops_the_copy",
                ])
                .env(FORCE, "1")
                .env(CHILD, "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}"
            );
            return;
        }
        let dir = TempTree::new();
        dir.write("app/file", b"data");
        let mut budget = SnapshotBudget::new(1 << 30);
        let err = dir
            .copy_tree(&dir.0.join("app"), "copy", RuntimeFilter::None, &mut budget)
            .unwrap_err();
        assert!(err.contains("Insufficient disk space to snapshot"), "{err}");
        assert!(!dir.0.join("copy/file").exists());
    }

    #[test]
    fn the_copy_budget_is_charged_before_a_file_is_created() {
        let dir = TempTree::new();
        dir.write("app/file", b"12345");
        let err = dir
            .copy_tree(
                &dir.0.join("app"),
                "copy",
                RuntimeFilter::None,
                &mut SnapshotBudget::new(4),
            )
            .unwrap_err();
        assert!(err.contains("exceeded the copy budget"), "{err}");
        assert!(!dir.0.join("copy/file").exists());
    }

    #[test]
    fn trees_are_removed_without_following_symlinks() {
        let dir = TempTree::new();
        let outside = dir.write("outside/file", b"stays");
        for name in ["one", "two"] {
            dir.write(&format!("{name}/a/b/file"), b"x");
            symlink("../outside", dir.0.join(name).join("link")).unwrap();
            symlink("../../outside/file", dir.0.join(name).join("a/link")).unwrap();
            chmod(&dir.0.join(name).join("a/b"), 0o500);
        }
        let dir_fd = dir.dir_fd();
        rmtree_at(dir_fd.as_raw_fd(), OsStr::new("one"), None, 0).unwrap();
        force_remove_backup_tree(&dir.0.join("two"));
        assert!(!dir.0.join("one").exists() && !dir.0.join("two").exists());
        assert_eq!(std::fs::read(outside).unwrap(), b"stays");

        // A directory that readdir reported as a file is left to the directory branch.
        dir.write("three/file", b"x");
        let removed = unlink_known_non_dir(dir_fd.as_raw_fd(), OsStr::new("three"), libc::DT_REG);
        assert!(!removed.unwrap());
        let gone = unlink_known_non_dir(dir_fd.as_raw_fd(), OsStr::new("gone"), libc::DT_REG);
        assert!(gone.unwrap());
    }

    /// Median time of `run` for the old and the new code, with an untimed `reset` after each.
    fn compare(name: &str, mut run: impl FnMut(bool), mut reset: impl FnMut()) {
        const ROUNDS: usize = 15;
        let mut times = [Vec::new(), Vec::new()];
        // The first round only warms the caches.
        for round in 0..=ROUNDS {
            for (new, times) in times.iter_mut().enumerate() {
                let start = Instant::now();
                run(new == 1);
                let elapsed = start.elapsed();
                reset();
                if round > 0 {
                    times.push(elapsed);
                }
            }
        }
        let [was, now]: [Duration; 2] = times.map(|mut times| {
            times.sort();
            times[ROUNDS / 2]
        });
        println!(
            "bench_2c {name:<48} BEFORE {was:>9.1?}  AFTER {now:>9.1?}  speedup {:.1}x",
            was.as_secs_f64() / now.as_secs_f64()
        );
    }

    fn compare_copies(name: &str, dir: &TempTree, src: &Path, filter: RuntimeFilter) {
        let dir_fd = dir.dir_fd();
        compare(
            name,
            |new| {
                let copy = if new {
                    copy_dir_recursive_at
                } else {
                    before::copy_dir_recursive_at
                };
                copy(
                    src,
                    dir_fd.as_raw_fd(),
                    OsStr::new("copy"),
                    src,
                    Some(&mut Vec::new()),
                    filter,
                    Some(&mut SnapshotBudget::new(1 << 40)),
                    true,
                    0,
                )
                .unwrap();
            },
            || force_remove_backup_tree(&dir.0.join("copy")),
        );
    }

    /// Set `TMPDIR` to choose the filesystem.
    #[test]
    #[ignore = "benchmark"]
    fn bench_2c_runtime_snapshot() {
        let dir = TempTree::new();
        // 400 kept files, four of them 8 MiB, and 4,000 files in excluded directories.
        let small = noise(12_000);
        for i in 0..396 {
            dir.write(
                &format!("app/src/{}/{i}.py", i % 20),
                &small[..500 + i * 29],
            );
        }
        let large = noise(8 << 20);
        for i in 0..4 {
            dir.write(&format!("app/data/{i}.db"), &large);
        }
        for i in 0..4000 {
            let parent = ["env/lib", "frontend/node_modules"][i % 2];
            dir.write(&format!("app/{parent}/{}/{i}.js", i % 100), b"excluded");
        }
        // The same number of excluded files next to the kept ones.
        for i in 0..4000 {
            dir.write(&format!("books/{}/{i}.epub", i % 100), b"excluded");
        }
        for i in 0..400 {
            dir.write(&format!("books/{}/{i}.json", i % 100), &small[..500]);
        }
        for i in 0..4000 {
            dir.write(&format!("blobs/data/{i:040x}"), b"excluded");
        }
        dir.write("blobs/data/gokapi.sqlite", &small);
        let app = dir.0.join("app");

        compare_copies("copy app, 4,000 files in excluded dirs", &dir, &app, BULK);
        let code = app.join("src");
        compare_copies("copy 396 small files", &dir, &code, RuntimeFilter::None);
        let data = app.join("data");
        compare_copies("copy 4 files of 8 MiB", &dir, &data, RuntimeFilter::None);
        let books = dir.0.join("books");
        compare_copies(
            "copy library, 4,000 excluded among 400 kept",
            &dir,
            &books,
            RuntimeFilter::Calibre,
        );
        let blobs = dir.0.join("blobs");
        compare_copies(
            "copy 1 database beside 4,000 excluded blobs",
            &dir,
            &blobs,
            RuntimeFilter::Gokapi,
        );

        let dir_fd = dir.dir_fd();
        for (name, target) in [("app", &app), ("blobs", &blobs)] {
            compare(
                &format!("depth check of live {name}"),
                |new| {
                    let verify = if new {
                        verify_live_dir_depth_fd
                    } else {
                        before::verify_live_dir_depth_fd
                    };
                    let fd = dir_fd.as_raw_fd();
                    verify(fd, OsStr::new(name), target, RuntimeFilter::None).unwrap();
                },
                || {},
            );
            let receipts: Vec<FileSnapshot> = (0..50)
                .map(|i| FileSnapshot::absent(target.join(format!("{i}/.af-version"))))
                .collect();
            compare(
                &format!("untracked receipts in live {name}"),
                |new| {
                    let remove = if new {
                        remove_untracked_receipt_files_fd
                    } else {
                        before::remove_untracked_receipt_files_fd
                    };
                    remove(target, None, &receipts, RuntimeFilter::None);
                },
                || {},
            );
        }

        let doomed = || {
            for i in 0..4000 {
                dir.write(&format!("doomed/{}/{i}", i % 100), b"");
            }
        };
        doomed();
        compare(
            "remove a tree of 4,000 files",
            |new| {
                let remove = if new { rmtree_at } else { before::rmtree_at };
                remove(dir_fd.as_raw_fd(), OsStr::new("doomed"), None, 0).unwrap();
            },
            doomed,
        );
    }

    /// The code that this module replaced, to compare results and speed with.
    mod before {
        use super::super::{
            clip_path_for_error, cstr_from_os, cstr_from_os_io, format_depth_exceeded_error,
            fstat_fd, open_dir_chain_nofollow_io, remove_created_dir_if_owned,
        };
        use super::*;

        pub(super) fn readlinkat_fd(dir_fd: RawFd, name: &OsStr) -> std::io::Result<PathBuf> {
            let c_name = cstr_from_os_io(name)?;
            let mut cap = 256usize;
            loop {
                let mut buf = vec![0u8; cap];
                let n = unsafe {
                    libc::readlinkat(
                        dir_fd,
                        c_name.as_ptr(),
                        buf.as_mut_ptr() as *mut libc::c_char,
                        buf.len(),
                    )
                };
                if n < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let n = n as usize;
                if n < buf.len() {
                    buf.truncate(n);
                    return Ok(PathBuf::from(OsStr::from_bytes(&buf)));
                }
                if cap >= 65536 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "symlink target exceeds maximum length",
                    ));
                }
                cap *= 2;
            }
        }

        pub(super) fn fstatat_nofollow(dir_fd: RawFd, name: &OsStr) -> std::io::Result<libc::stat> {
            let c_name = cstr_from_os_io(name)?;
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            if unsafe { libc::fstatat(dir_fd, c_name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) }
                != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(st)
        }

        pub(super) fn apply_fd_owner_and_mode(
            fd: RawFd,
            uid: u32,
            gid: u32,
            mode: u32,
        ) -> std::io::Result<()> {
            if unsafe { libc::geteuid() } == 0
                && unsafe { libc::fchown(fd, uid as libc::uid_t, gid as libc::gid_t) } != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            if unsafe { libc::fchmod(fd, (mode & 0o7777) as libc::mode_t) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        }

        pub(super) fn fchownat_nofollow(
            dir_fd: RawFd,
            name: &OsStr,
            uid: u32,
            gid: u32,
        ) -> std::io::Result<()> {
            let c_name = cstr_from_os_io(name)?;
            if unsafe {
                libc::fchownat(
                    dir_fd,
                    c_name.as_ptr(),
                    uid as libc::uid_t,
                    gid as libc::gid_t,
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            } != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        }

        pub(super) fn unlinkat_fd(
            dir_fd: RawFd,
            name: &OsStr,
            is_dir: bool,
        ) -> std::io::Result<()> {
            let c_name = cstr_from_os_io(name)?;
            let flags = if is_dir { libc::AT_REMOVEDIR } else { 0 };
            if unsafe { libc::unlinkat(dir_fd, c_name.as_ptr(), flags) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        }

        pub(super) fn read_dir_names_at(dir_fd: RawFd) -> std::io::Result<Vec<OsString>> {
            let dup_fd = unsafe { libc::fcntl(dir_fd, libc::F_DUPFD_CLOEXEC, 0) };
            if dup_fd < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let dir_ptr = unsafe { libc::fdopendir(dup_fd) };
            if dir_ptr.is_null() {
                let err = std::io::Error::last_os_error();
                unsafe { libc::close(dup_fd) };
                return Err(err);
            }
            unsafe { libc::rewinddir(dir_ptr) };
            let mut names = Vec::new();
            let mut read_err = None;
            loop {
                unsafe { *libc::__errno_location() = 0 };
                let entry = unsafe { libc::readdir(dir_ptr) };
                if entry.is_null() {
                    let err_no = unsafe { *libc::__errno_location() };
                    if err_no != 0 {
                        read_err = Some(std::io::Error::from_raw_os_error(err_no));
                    }
                    break;
                }
                let name_bytes = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()).to_bytes() };
                if name_bytes == b"." || name_bytes == b".." {
                    continue;
                }
                names.push(OsStr::from_bytes(name_bytes).to_os_string());
            }
            unsafe { libc::closedir(dir_ptr) };
            if let Some(err) = read_err {
                return Err(err);
            }
            Ok(names)
        }

        pub(super) fn rmtree_at(
            dir_fd: RawFd,
            name: &OsStr,
            root_dev: Option<u64>,
            depth: usize,
        ) -> std::io::Result<()> {
            let st = match fstatat_nofollow(dir_fd, name) {
                Ok(st) => st,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e),
            };
            if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
                return unlinkat_fd(dir_fd, name, false);
            }
            if depth > MAX_RESTORE_WALK_DEPTH {
                return Err(std::io::Error::other(format_depth_exceeded_error(
                    Path::new(name),
                    Path::new(""),
                    depth,
                    DepthErrorPhase::PostSwap,
                )));
            }
            if let Some(expected_dev) = root_dev {
                if st.st_dev != expected_dev {
                    return Err(std::io::Error::from_raw_os_error(libc::EXDEV));
                }
            }
            let cur_dev = root_dev.unwrap_or(st.st_dev);
            let c_name = cstr_from_os_io(name)?;
            let sub_raw = unsafe {
                libc::openat(
                    dir_fd,
                    c_name.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if sub_raw < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let sub_fd = unsafe { OwnedFd::from_raw_fd(sub_raw) };
            let sub_st = fstat_fd(sub_fd.as_raw_fd())?;
            if sub_st.st_dev != cur_dev {
                return Err(std::io::Error::from_raw_os_error(libc::EXDEV));
            }
            if (sub_st.st_mode & 0o700) != 0o700 {
                let _ =
                    unsafe { libc::fchmod(sub_fd.as_raw_fd(), (sub_st.st_mode & 0o7777) | 0o700) };
            }
            for child in read_dir_names_at(sub_fd.as_raw_fd())? {
                rmtree_at(sub_fd.as_raw_fd(), &child, Some(cur_dev), depth + 1)?;
            }
            drop(sub_fd);
            unlinkat_fd(dir_fd, name, true)
        }

        pub(super) fn verify_live_dir_depth_fd(
            parent_fd: RawFd,
            name: &OsStr,
            target_path: &Path,
            filter: RuntimeFilter,
        ) -> Result<(), String> {
            let c_name = cstr_from_os(name)?;
            let root_raw = unsafe {
                libc::openat(
                    parent_fd,
                    c_name.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if root_raw < 0 {
                return Ok(());
            }
            let root_fd = unsafe { OwnedFd::from_raw_fd(root_raw) };

            fn walk_depth_fd(
                curr_fd: RawFd,
                target_path: &Path,
                rel_path: &Path,
                filter: RuntimeFilter,
                depth: usize,
            ) -> Result<(), String> {
                if depth > MAX_RESTORE_WALK_DEPTH {
                    return Err(format_depth_exceeded_error(
                        target_path,
                        rel_path,
                        depth,
                        DepthErrorPhase::Precheck,
                    ));
                }
                let Ok(names) = read_dir_names_at(curr_fd) else {
                    return Ok(());
                };
                for fname in names {
                    let Ok(st) = fstatat_nofollow(curr_fd, &fname) else {
                        continue;
                    };
                    if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
                        continue;
                    }
                    let child_rel = rel_path.join(&fname);
                    // Skip excluded subtrees: retain moves them as a single renameat without recursing.
                    if filter.excludes(&child_rel, true) {
                        continue;
                    }
                    let Ok(c_child) = cstr_from_os(&fname) else {
                        continue;
                    };
                    let sub_raw = unsafe {
                        libc::openat(
                            curr_fd,
                            c_child.as_ptr(),
                            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                        )
                    };
                    if sub_raw < 0 {
                        continue;
                    }
                    let sub_fd = unsafe { OwnedFd::from_raw_fd(sub_raw) };
                    walk_depth_fd(
                        sub_fd.as_raw_fd(),
                        target_path,
                        &child_rel,
                        filter,
                        depth + 1,
                    )?;
                }
                Ok(())
            }

            walk_depth_fd(root_fd.as_raw_fd(), target_path, Path::new(""), filter, 0)
        }

        pub(super) fn copy_range_sparse(
            src_file: &mut std::fs::File,
            dst_file: &mut std::fs::File,
            start: u64,
            end: u64,
        ) -> std::io::Result<()> {
            use std::io::{Read, Seek, SeekFrom, Write};
            src_file.seek(SeekFrom::Start(start))?;
            dst_file.seek(SeekFrom::Start(start))?;
            let mut remaining = end.saturating_sub(start);
            let mut buf = [0u8; 64 * 1024];

            while remaining > 0 {
                let to_read = remaining.min(buf.len() as u64) as usize;
                let n = src_file.read(&mut buf[..to_read])?;
                if n == 0 {
                    break;
                }
                if buf[..n].iter().all(|&b| b == 0) {
                    dst_file.seek(SeekFrom::Current(n as i64))?;
                } else {
                    dst_file.write_all(&buf[..n])?;
                }
                remaining = remaining.saturating_sub(n as u64);
            }
            dst_file.flush()?;
            Ok(())
        }

        #[allow(clippy::too_many_arguments)]
        pub(super) fn copy_open_file_to_dir_fd(
            mut src_file: std::fs::File,
            src_display: &Path,
            dst_dir_fd: RawFd,
            dst_name: &OsStr,
            blocks: u64,
            len: u64,
            uid: u32,
            gid: u32,
            mode: u32,
            override_meta: Option<(u32, u32, u32)>,
        ) -> Result<(), String> {
            {
                let mut vfs: libc::statvfs = unsafe { std::mem::zeroed() };
                if unsafe { libc::fstatvfs(dst_dir_fd, &mut vfs) } == 0 {
                    let needed_bytes = blocks.saturating_mul(512);
                    let avail_bytes = (vfs.f_bavail as u64).saturating_mul(vfs.f_frsize as u64);
                    if needed_bytes > avail_bytes {
                        return Err(format!(
                    "Insufficient disk space to snapshot {}: need {} bytes, available {} bytes",
                    src_display.display(),
                    needed_bytes,
                    avail_bytes
                ));
                    }
                }
            }

            #[cfg(test)]
            {
                if std::env::var("AETHERFLOW_TEST_FORCE_DISK_FULL").is_ok() {
                    return Err(format!(
                "Insufficient disk space to snapshot {}: need 1000000000 bytes, available 0 bytes",
                src_display.display()
            ));
                }
            }

            if !src_file.metadata().is_ok_and(|metadata| metadata.is_file()) {
                return Err(format!(
                    "Snapshot source {} is no longer a regular file",
                    src_display.display()
                ));
            }

            let c_dst_name = cstr_from_os(dst_name)?;
            let dst_raw = unsafe {
                libc::openat(
                    dst_dir_fd,
                    c_dst_name.as_ptr(),
                    libc::O_WRONLY
                        | libc::O_CREAT
                        | libc::O_EXCL
                        | libc::O_NOFOLLOW
                        | libc::O_CLOEXEC,
                    0o600,
                )
            };
            if dst_raw < 0 {
                return Err(format!(
                    "Failed to create {}: {}",
                    dst_name.to_string_lossy(),
                    std::io::Error::last_os_error()
                ));
            }
            let mut dst_file = unsafe { std::fs::File::from_raw_fd(dst_raw) };

            #[cfg(target_os = "linux")]
            let reflink_ok = {
                let src_fd = src_file.as_raw_fd();
                let dst_fd = dst_file.as_raw_fd();
                unsafe { libc::ioctl(dst_fd, 0x40049409 as libc::c_ulong, src_fd) == 0 }
            };
            #[cfg(not(target_os = "linux"))]
            let reflink_ok = false;

            if !reflink_ok {
                if let Err(e) = dst_file.set_len(len) {
                    drop(dst_file);
                    let _ = unlinkat_fd(dst_dir_fd, dst_name, false);
                    return Err(format!(
                        "Failed to set len on {}: {}",
                        dst_name.to_string_lossy(),
                        e
                    ));
                }

                #[cfg(target_os = "linux")]
                if len > 0 {
                    let src_fd = src_file.as_raw_fd();
                    let mut offset: u64 = 0;
                    let mut seek_data_supported = true;

                    while offset < len {
                        let data_start =
                            unsafe { libc::lseek(src_fd, offset as libc::off_t, libc::SEEK_DATA) };
                        if data_start < 0 {
                            let err = std::io::Error::last_os_error();
                            if err.raw_os_error() == Some(libc::ENXIO) {
                                break;
                            } else {
                                seek_data_supported = false;
                                break;
                            }
                        }
                        let data_start = data_start as u64;
                        if data_start >= len {
                            break;
                        }
                        let next_hole = unsafe {
                            libc::lseek(src_fd, data_start as libc::off_t, libc::SEEK_HOLE)
                        };
                        let extent_end = if next_hole < 0 {
                            len
                        } else {
                            (next_hole as u64).min(len)
                        };
                        if extent_end <= data_start {
                            break;
                        }

                        if let Err(e) =
                            copy_range_sparse(&mut src_file, &mut dst_file, data_start, extent_end)
                        {
                            drop(dst_file);
                            let _ = unlinkat_fd(dst_dir_fd, dst_name, false);
                            return Err(format!(
                                "Failed to copy range in {}: {}",
                                src_display.display(),
                                e
                            ));
                        }

                        offset = extent_end;
                    }

                    if !seek_data_supported {
                        if let Err(e) = copy_range_sparse(&mut src_file, &mut dst_file, 0, len) {
                            drop(dst_file);
                            let _ = unlinkat_fd(dst_dir_fd, dst_name, false);
                            return Err(format!(
                                "Failed to copy file {}: {}",
                                src_display.display(),
                                e
                            ));
                        }
                    }
                }

                #[cfg(not(target_os = "linux"))]
                if len > 0 {
                    if let Err(e) = copy_range_sparse(&mut src_file, &mut dst_file, 0, len) {
                        drop(dst_file);
                        let _ = unlinkat_fd(dst_dir_fd, dst_name, false);
                        return Err(format!(
                            "Failed to copy file {}: {}",
                            src_display.display(),
                            e
                        ));
                    }
                }
            }

            let (target_mode, target_uid, target_gid) = override_meta.unwrap_or((mode, uid, gid));
            if let Err(e) =
                apply_fd_owner_and_mode(dst_file.as_raw_fd(), target_uid, target_gid, target_mode)
            {
                drop(dst_file);
                let _ = unlinkat_fd(dst_dir_fd, dst_name, false);
                return Err(format!(
                    "Failed to apply owner/mode on {}: {}",
                    dst_name.to_string_lossy(),
                    e
                ));
            }

            drop(src_file);
            drop(dst_file);
            Ok(())
        }

        pub(super) fn copy_file_at_fd(
            src_dir_fd: RawFd,
            src_name: &OsStr,
            src_display: &Path,
            dst_dir_fd: RawFd,
            dst_name: &OsStr,
            st: &libc::stat,
            override_meta: Option<(u32, u32, u32)>,
        ) -> Result<(), String> {
            let c_src = cstr_from_os(src_name)?;
            let src_raw = unsafe {
                libc::openat(
                    src_dir_fd,
                    c_src.as_ptr(),
                    libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
                )
            };
            if src_raw < 0 {
                return Err(format!(
                    "Failed to open {}: {}",
                    clip_path_for_error(src_display),
                    std::io::Error::last_os_error()
                ));
            }
            let src_file = unsafe { std::fs::File::from_raw_fd(src_raw) };
            copy_open_file_to_dir_fd(
                src_file,
                src_display,
                dst_dir_fd,
                dst_name,
                st.st_blocks.max(0) as u64,
                st.st_size.max(0) as u64,
                st.st_uid,
                st.st_gid,
                st.st_mode,
                override_meta,
            )
        }

        pub(super) fn remove_untracked_receipt_files_fd(
            dir: &Path,
            fs_root: Option<&Path>,
            embedded: &[FileSnapshot],
            filter: RuntimeFilter,
        ) {
            let Ok(root_fd) = open_dir_chain_nofollow_io(dir, fs_root, false) else {
                return;
            };
            fn walk_fd(
                curr_fd: RawFd,
                curr_path: &Path,
                root: &Path,
                embedded: &[FileSnapshot],
                filter: RuntimeFilter,
                depth: usize,
            ) {
                if depth > MAX_RESTORE_WALK_DEPTH {
                    tracing::warn!(
                        path = %curr_path.display(),
                        max_depth = MAX_RESTORE_WALK_DEPTH,
                        "Stopping untracked receipt cleanup at maximum walk depth"
                    );
                    return;
                }
                let Ok(names) = read_dir_names_at(curr_fd) else {
                    return;
                };
                for fname in names {
                    let Ok(st) = fstatat_nofollow(curr_fd, &fname) else {
                        continue;
                    };
                    let ftype = st.st_mode & libc::S_IFMT;
                    if ftype == libc::S_IFLNK {
                        continue;
                    }
                    let p = curr_path.join(&fname);
                    let rel = p.strip_prefix(root).unwrap_or(&p);
                    if ftype == libc::S_IFDIR {
                        if filter.excludes(rel, true) {
                            continue;
                        }
                        let Ok(c_name) = cstr_from_os(&fname) else {
                            continue;
                        };
                        let sub_raw = unsafe {
                            libc::openat(
                                curr_fd,
                                c_name.as_ptr(),
                                libc::O_RDONLY
                                    | libc::O_DIRECTORY
                                    | libc::O_NOFOLLOW
                                    | libc::O_CLOEXEC,
                            )
                        };
                        if sub_raw >= 0 {
                            let sub_fd = unsafe { OwnedFd::from_raw_fd(sub_raw) };
                            walk_fd(sub_fd.as_raw_fd(), &p, root, embedded, filter, depth + 1);
                        }
                    } else if ftype == libc::S_IFREG
                        && is_receipt_file_name(&fname.to_string_lossy())
                        && !embedded.iter().any(|snap| snap.path == p)
                    {
                        let _ = unlinkat_fd(curr_fd, &fname, false);
                    }
                }
            }
            walk_fd(root_fd.as_raw_fd(), dir, dir, embedded, filter, 0);
        }

        #[allow(clippy::too_many_arguments)]
        pub(super) fn copy_dir_fd_recursive_at(
            src_dir_fd: RawFd,
            rel_path: &Path,
            dst_parent_fd: RawFd,
            dst_name: &OsStr,
            root: &Path,
            mut embedded_receipts: Option<&mut Vec<FileSnapshot>>,
            filter: RuntimeFilter,
            mut budget: Option<&mut SnapshotBudget>,
            apply_final_mode: bool,
            depth: usize,
            phase: DepthErrorPhase,
        ) -> Result<OwnedFd, String> {
            if depth > MAX_RESTORE_WALK_DEPTH {
                return Err(format_depth_exceeded_error(root, rel_path, depth, phase));
            }
            let src_st = fstat_fd(src_dir_fd).map_err(|e| {
                format!(
                    "Failed to stat {}: {}",
                    clip_path_for_error(&root.join(rel_path)),
                    e
                )
            })?;
            let c_dst_name = cstr_from_os(dst_name)?;
            if unsafe { libc::mkdirat(dst_parent_fd, c_dst_name.as_ptr(), 0o700) } != 0 {
                return Err(format!(
                    "Failed to create dir {}: {}",
                    dst_name.to_string_lossy(),
                    std::io::Error::last_os_error()
                ));
            }
            let dst_raw = unsafe {
                libc::openat(
                    dst_parent_fd,
                    c_dst_name.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if dst_raw < 0 {
                let err = std::io::Error::last_os_error();
                remove_created_dir_if_owned(dst_parent_fd, dst_name, unsafe { libc::geteuid() });
                return Err(format!(
                    "Failed to open created dir {}: {}",
                    dst_name.to_string_lossy(),
                    err
                ));
            }
            let dst_fd = unsafe { OwnedFd::from_raw_fd(dst_raw) };

            // PermissionDenied is never skipped. A partial directory backup would
            // delete unread files such as mode 000 databases on restore.
            let names = read_dir_names_at(src_dir_fd).map_err(|e| {
                format!(
                    "Failed to read dir {}: {}",
                    clip_path_for_error(&root.join(rel_path)),
                    e
                )
            })?;
            for file_name in names {
                let name_str = file_name.to_string_lossy();
                if name_str.starts_with(".af-backup.") || name_str.contains(".af-backup.") {
                    continue;
                }
                let child_rel = rel_path.join(&file_name);
                let child_src = root.join(&child_rel);
                let st = fstatat_nofollow(src_dir_fd, &file_name).map_err(|e| {
                    format!("Failed to stat {}: {}", clip_path_for_error(&child_src), e)
                })?;
                let ftype = st.st_mode & libc::S_IFMT;
                if filter.excludes(&child_rel, ftype == libc::S_IFDIR) {
                    continue;
                }
                if ftype == libc::S_IFLNK {
                    let target = readlinkat_fd(src_dir_fd, &file_name).map_err(|e| {
                        format!(
                            "Failed to read symlink {}: {}",
                            clip_path_for_error(&child_src),
                            e
                        )
                    })?;
                    let c_target = cstr_from_os(target.as_os_str())?;
                    let c_child = cstr_from_os(&file_name)?;
                    if unsafe {
                        libc::symlinkat(c_target.as_ptr(), dst_fd.as_raw_fd(), c_child.as_ptr())
                    } != 0
                    {
                        return Err(format!(
                            "Failed to create symlink {}: {}",
                            file_name.to_string_lossy(),
                            std::io::Error::last_os_error()
                        ));
                    }
                    if unsafe { libc::geteuid() } == 0 {
                        let _ =
                            fchownat_nofollow(dst_fd.as_raw_fd(), &file_name, st.st_uid, st.st_gid);
                    }
                } else if ftype == libc::S_IFDIR {
                    let c_child = cstr_from_os(&file_name)?;
                    let sub_src_raw = unsafe {
                        libc::openat(
                            src_dir_fd,
                            c_child.as_ptr(),
                            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                        )
                    };
                    if sub_src_raw < 0 {
                        return Err(format!(
                            "Failed to open dir {}: {}",
                            clip_path_for_error(&child_src),
                            std::io::Error::last_os_error()
                        ));
                    }
                    let sub_src_fd = unsafe { OwnedFd::from_raw_fd(sub_src_raw) };
                    let receipts_sub = embedded_receipts.as_deref_mut();
                    let _ = copy_dir_fd_recursive_at(
                        sub_src_fd.as_raw_fd(),
                        &child_rel,
                        dst_fd.as_raw_fd(),
                        &file_name,
                        root,
                        receipts_sub,
                        filter,
                        budget.as_deref_mut(),
                        true,
                        depth + 1,
                        phase,
                    )?;
                } else if ftype == libc::S_IFREG {
                    if let Some(budget) = budget.as_deref_mut() {
                        budget.charge(&child_src, st.st_size.max(0) as u64)?;
                    }
                    if let Some(ref mut receipts) = embedded_receipts {
                        if is_receipt_file_name(&name_str) {
                            let state = read_file_entry_bounded_nofollow(&child_src, 1024 * 1024)?;
                            receipts.push(FileSnapshot {
                                path: child_src,
                                state,
                            });
                            continue;
                        }
                    }
                    if let Err(e) = copy_file_at_fd(
                        src_dir_fd,
                        &file_name,
                        &child_src,
                        dst_fd.as_raw_fd(),
                        &file_name,
                        &st,
                        None,
                    ) {
                        return Err(format!(
                            "Failed to copy file {}: {}",
                            clip_path_for_error(&child_src),
                            e
                        ));
                    }
                }
            }
            if apply_final_mode {
                apply_fd_owner_and_mode(
                    dst_fd.as_raw_fd(),
                    src_st.st_uid,
                    src_st.st_gid,
                    src_st.st_mode,
                )
                .map_err(|e| {
                    format!(
                        "Failed to apply owner/mode on {}: {}",
                        dst_name.to_string_lossy(),
                        e
                    )
                })?;
            }
            Ok(dst_fd)
        }

        #[allow(clippy::too_many_arguments)]
        pub(super) fn copy_dir_recursive_at(
            src: &Path,
            dst_parent_fd: RawFd,
            dst_name: &OsStr,
            root: &Path,
            embedded_receipts: Option<&mut Vec<FileSnapshot>>,
            filter: RuntimeFilter,
            budget: Option<&mut SnapshotBudget>,
            apply_final_mode: bool,
            depth: usize,
        ) -> Result<OwnedFd, String> {
            let phase = if budget.is_some() {
                DepthErrorPhase::Capture
            } else {
                DepthErrorPhase::Precheck
            };
            let c_src = cstr_from_os(src.as_os_str())?;
            let src_raw = unsafe {
                libc::open(
                    c_src.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if src_raw < 0 {
                return Err(format!(
                    "Failed to open dir {}: {}",
                    clip_path_for_error(src),
                    std::io::Error::last_os_error()
                ));
            }
            let src_fd = unsafe { OwnedFd::from_raw_fd(src_raw) };
            copy_dir_fd_recursive_at(
                src_fd.as_raw_fd(),
                Path::new(""),
                dst_parent_fd,
                dst_name,
                root,
                embedded_receipts,
                filter,
                budget,
                apply_final_mode,
                depth,
                phase,
            )
        }
    }
}
