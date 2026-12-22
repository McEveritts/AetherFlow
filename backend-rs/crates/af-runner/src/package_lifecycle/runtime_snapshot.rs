use super::receipt_snapshots::{
    read_file_entry_bounded_nofollow, restore_embedded_receipts, FileSnapshot,
};
use super::recovery_storage::prepare_runtime_snapshot_backup_root;
use super::runtime_targets::{
    candidate_runtime_targets, is_protected_root, is_receipt_file_name,
    is_trusted_merged_usr_symlink, verify_no_symlink_ancestors_with_root, RuntimeTargetKind,
};
use super::snapshot_policy::{preflight_runtime_snapshot, RuntimeFilter, SnapshotBudget};
use std::ffi::{CStr, CString, OsStr, OsString};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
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

pub(super) fn fstat_fd(fd: RawFd) -> std::io::Result<libc::stat> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(st)
}

pub(super) fn fstatat_nofollow(dir_fd: RawFd, name: &OsStr) -> std::io::Result<libc::stat> {
    let c_name = cstr_from_os_io(name)?;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatat(dir_fd, c_name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(st)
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
        let _ = unsafe { libc::fchmod(sub_fd.as_raw_fd(), (sub_st.st_mode & 0o7777) | 0o700) };
    }
    for child in read_dir_names_at(sub_fd.as_raw_fd())? {
        rmtree_at(sub_fd.as_raw_fd(), &child, Some(cur_dev), depth + 1)?;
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

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn cleanup_private_stage_dir(
    parent_fd: RawFd,
    stage_name: &OsStr,
    stage_fd: RawFd,
    expected_dev: u64,
    expected_ino: u64,
) {
    cleanup_private_stage_dir_with_path(
        parent_fd,
        stage_name,
        stage_fd,
        expected_dev,
        expected_ino,
        None,
    );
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
        let initial_names = read_dir_names_at(root_fd.as_raw_fd()).unwrap_or_default();
        let mut stack: Vec<(OwnedFd, Vec<OsString>, Option<OsString>)> =
            vec![(root_fd, initial_names, None)];
        while let Some(frame) = stack.last_mut() {
            if let Some(child) = frame.1.pop() {
                let dir_fd = frame.0.as_raw_fd();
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
                let children = read_dir_names_at(sub_fd.as_raw_fd()).unwrap_or_default();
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
        if self.preserve_on_drop {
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

fn copy_range_sparse(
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
fn copy_open_file_to_dir_fd(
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
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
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
                let next_hole =
                    unsafe { libc::lseek(src_fd, data_start as libc::off_t, libc::SEEK_HOLE) };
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
    copy_open_file_to_dir_fd(
        src_file,
        src,
        dst_dir_fd,
        dst_name,
        meta.blocks(),
        meta.len(),
        meta.uid(),
        meta.gid(),
        meta.mode(),
        override_meta,
    )
}

fn copy_file_at_fd(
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

fn copy_live_receipts_to_stage_fd(
    live_parent_fd: RawFd,
    live_name: &OsStr,
    stage_root_fd: RawFd,
    filter: RuntimeFilter,
) -> Result<(), String> {
    let c_live = cstr_from_os(live_name)?;
    let live_raw = unsafe {
        libc::openat(
            live_parent_fd,
            c_live.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if live_raw < 0 {
        return Ok(());
    }
    let live_fd = unsafe { OwnedFd::from_raw_fd(live_raw) };

    fn walk_fd(
        curr_live_fd: RawFd,
        rel_path: &Path,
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
        let names = match read_dir_names_at(curr_live_fd) {
            Ok(n) => n,
            Err(_) => return Ok(()),
        };
        for fname in names {
            let Ok(st) = fstatat_nofollow(curr_live_fd, &fname) else {
                continue;
            };
            let child_rel = rel_path.join(&fname);
            let ftype = st.st_mode & libc::S_IFMT;
            if ftype == libc::S_IFLNK {
                continue;
            }
            if ftype == libc::S_IFDIR {
                if filter.excludes(&child_rel, true) {
                    continue;
                }
                let Ok(c_name) = cstr_from_os(&fname) else {
                    continue;
                };
                // Deliberately skip directories absent from the snapshot: Phase 3 deletes any
                // untracked receipt under a snapshot-absent directory anyway, so creating one
                // here would only leave an empty directory behind (more faithful than base) and
                // avoids extra walks on planted post-capture directory chains.
                let sub_stage_raw = unsafe {
                    libc::openat(
                        curr_stage_fd,
                        c_name.as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                };
                if sub_stage_raw < 0 {
                    continue;
                }
                let sub_stage_fd = unsafe { OwnedFd::from_raw_fd(sub_stage_raw) };
                let sub_live_raw = unsafe {
                    libc::openat(
                        curr_live_fd,
                        c_name.as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                };
                if sub_live_raw < 0 {
                    continue;
                }
                let sub_live_fd = unsafe { OwnedFd::from_raw_fd(sub_live_raw) };
                walk_fd(
                    sub_live_fd.as_raw_fd(),
                    &child_rel,
                    sub_stage_fd.as_raw_fd(),
                    filter,
                    depth + 1,
                )?;
            } else if ftype == libc::S_IFREG {
                let name_str = fname.to_string_lossy();
                if !is_receipt_file_name(&name_str) {
                    continue;
                }
                let Ok(c_name) = cstr_from_os(&fname) else {
                    continue;
                };
                let src_raw = unsafe {
                    libc::openat(
                        curr_live_fd,
                        c_name.as_ptr(),
                        libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
                    )
                };
                if src_raw < 0 {
                    continue;
                }
                let mut src_file = unsafe { std::fs::File::from_raw_fd(src_raw) };
                if !src_file.metadata().is_ok_and(|m| m.is_file()) {
                    continue;
                }
                let _ = unlinkat_fd(curr_stage_fd, &fname, false);
                let dst_raw = unsafe {
                    libc::openat(
                        curr_stage_fd,
                        c_name.as_ptr(),
                        libc::O_WRONLY
                            | libc::O_CREAT
                            | libc::O_EXCL
                            | libc::O_NOFOLLOW
                            | libc::O_CLOEXEC,
                        0o600,
                    )
                };
                if dst_raw < 0 {
                    continue;
                }
                let mut dst_file = unsafe { std::fs::File::from_raw_fd(dst_raw) };
                let _ = std::io::copy(&mut src_file, &mut dst_file);
            }
        }
        Ok(())
    }

    walk_fd(live_fd.as_raw_fd(), Path::new(""), stage_root_fd, filter, 0)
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
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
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
fn copy_dir_fd_recursive_at(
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
        let st = fstatat_nofollow(src_dir_fd, &file_name)
            .map_err(|e| format!("Failed to stat {}: {}", clip_path_for_error(&child_src), e))?;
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
            if unsafe { libc::symlinkat(c_target.as_ptr(), dst_fd.as_raw_fd(), c_child.as_ptr()) }
                != 0
            {
                return Err(format!(
                    "Failed to create symlink {}: {}",
                    file_name.to_string_lossy(),
                    std::io::Error::last_os_error()
                ));
            }
            if unsafe { libc::geteuid() } == 0 {
                let _ = fchownat_nofollow(dst_fd.as_raw_fd(), &file_name, st.st_uid, st.st_gid);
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
    #[cfg_attr(not(test), allow(dead_code))]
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
            target_path: &Path,
            rel_path: &Path,
            depth: usize,
        ) -> std::io::Result<bool> {
            let st = fstatat_nofollow(dir_fd, name)?;
            if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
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
            for child in read_dir_names_at(sub_fd.as_raw_fd())? {
                let child_rel = rel_path.join(&child);
                if dir_contains_any_non_dir_fd(
                    sub_fd.as_raw_fd(),
                    &child,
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
            for fname in read_dir_names_at(curr_fd)? {
                let st = fstatat_nofollow(curr_fd, &fname)?;
                let child_rel = rel_path.join(&fname);
                let ftype = st.st_mode & libc::S_IFMT;
                let excluded = filter.excludes(&child_rel, ftype == libc::S_IFDIR);
                if excluded {
                    if dir_contains_any_non_dir_fd(
                        curr_fd,
                        &fname,
                        target_path,
                        &child_rel,
                        depth + 1,
                    )? {
                        return Ok(true);
                    }
                } else if ftype == libc::S_IFDIR {
                    let c_name = cstr_from_os_io(&fname)?;
                    let sub_raw = unsafe {
                        libc::openat(
                            curr_fd,
                            c_name.as_ptr(),
                            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                        )
                    };
                    if sub_raw < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    let sub_fd = unsafe { OwnedFd::from_raw_fd(sub_raw) };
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
