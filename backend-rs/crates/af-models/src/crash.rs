//! What a process does after a panic.
//!
//! The workspace is built with `panic = "unwind"` so that the API server survives a crash in one
//! request or background job. Cargo cannot choose this per binary, so every other binary calls
//! [`abort_on_panic`] and still ends at the first crash.

use std::io::Write as _;
use std::sync::{
    LockResult, MutexGuard, RwLockReadGuard, RwLockWriteGuard, TryLockError, TryLockResult,
};

/// Ends the process at any panic, after the usual message, exactly as `panic = "abort"` would.
///
/// For processes whose half-finished work must not be cleaned up or continued by the code that
/// just failed: the privileged runner, the `af` command and the media helpers.
pub fn abort_on_panic() {
    abort_when(|| true);
}

/// Ends the process if the main thread panics. The server's accept loop runs there, so without
/// it the process would live on without serving anyone.
pub fn abort_on_main_thread_panic() {
    abort_when(|| std::thread::current().name() == Some("main"));
}

fn abort_when(fatal: fn() -> bool) {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        report(panic);
        if fatal() {
            std::process::abort();
        }
    }));
}

/// A [`std::sync::Mutex`] that one crash does not make unusable.
///
/// The standard mutex refuses every `lock` after a panic in a critical section. In a server that
/// keeps running, that turns one crash into a feature that is broken until the next restart. This
/// one hands out the value again, which suits caches, tickets and counters: at worst one entry is
/// missing or stale. `lock` keeps the standard signature but never returns an error.
#[derive(Debug, Default)]
pub struct Mutex<T> {
    untrusted_after_crash: Option<&'static str>,
    inner: std::sync::Mutex<T>,
}

impl<T> Mutex<T> {
    pub const fn new(value: T) -> Self {
        Self {
            untrusted_after_crash: None,
            inner: std::sync::Mutex::new(value),
        }
    }

    /// For state that cannot be trusted after a crash. The next `lock` ends the process, and the
    /// service manager starts it again with state read back from disk.
    pub const fn restart_after_crash(name: &'static str, value: T) -> Self {
        Self {
            untrusted_after_crash: Some(name),
            inner: std::sync::Mutex::new(value),
        }
    }
}

impl<T> Mutex<T> {
    pub fn lock(&self) -> LockResult<MutexGuard<'_, T>> {
        Ok(self.inner.lock().unwrap_or_else(|poisoned| {
            if let Some(name) = self.untrusted_after_crash {
                // Not `eprintln!`, which panics if the log is gone and would skip the exit.
                let _ = writeln!(
                    std::io::stderr(),
                    "The {name} cannot be trusted after a crash; exiting to be restarted"
                );
                std::process::abort();
            }
            self.inner.clear_poison();
            poisoned.into_inner()
        }))
    }
}

/// A [`std::sync::RwLock`] that one crash does not make unusable. See [`Mutex`].
#[derive(Debug, Default)]
pub struct RwLock<T>(std::sync::RwLock<T>);

impl<T> RwLock<T> {
    pub const fn new(value: T) -> Self {
        Self(std::sync::RwLock::new(value))
    }
}

impl<T> RwLock<T> {
    pub fn read(&self) -> LockResult<RwLockReadGuard<'_, T>> {
        Ok(self.0.read().unwrap_or_else(|poisoned| {
            self.0.clear_poison();
            poisoned.into_inner()
        }))
    }

    /// The only error is `WouldBlock`.
    pub fn try_read(&self) -> TryLockResult<RwLockReadGuard<'_, T>> {
        self.0.try_read().or_else(|error| match error {
            TryLockError::Poisoned(poisoned) => {
                self.0.clear_poison();
                Ok(poisoned.into_inner())
            }
            TryLockError::WouldBlock => Err(TryLockError::WouldBlock),
        })
    }

    pub fn write(&self) -> LockResult<RwLockWriteGuard<'_, T>> {
        Ok(self.0.write().unwrap_or_else(|poisoned| {
            self.0.clear_poison();
            poisoned.into_inner()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Output};
    use std::sync::Arc;

    fn crash_while<T: Send + Sync + 'static>(shared: &Arc<T>, hold: fn(&T)) {
        let shared = Arc::clone(shared);
        assert!(std::thread::spawn(move || hold(&shared)).join().is_err());
    }

    #[test]
    fn locks_stay_usable_after_a_crash_in_a_critical_section() {
        let mutex = Arc::new(Mutex::new(1));
        crash_while(&mutex, |mutex| {
            let mut value = mutex.lock().unwrap();
            *value = 2;
            panic!("injected crash");
        });
        assert_eq!(*mutex.lock().unwrap(), 2);

        let rwlock = Arc::new(RwLock::new(1));
        crash_while(&rwlock, |rwlock| {
            let mut value = rwlock.write().unwrap();
            *value = 2;
            panic!("injected crash");
        });
        assert_eq!(*rwlock.try_read().unwrap(), 2);
        assert_eq!(*rwlock.read().unwrap(), 2);
        *rwlock.write().unwrap() = 3;
        assert_eq!(*rwlock.read().unwrap(), 3);
    }

    /// Runs `test` again in a child process, where it may end the process.
    fn child(test: &str) -> Output {
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("crash::tests::{test}"), "--nocapture"])
            .env("AF_CRASH_TEST_CHILD", "1")
            .output()
            .unwrap()
    }

    fn is_child() -> bool {
        std::env::var_os("AF_CRASH_TEST_CHILD").is_some()
    }

    #[cfg(unix)]
    fn assert_aborted(output: &Output, message: &str) {
        use std::os::unix::process::ExitStatusExt;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.signal(), Some(libc::SIGABRT), "{stderr}");
        assert!(stderr.contains(message), "{stderr}");
    }

    #[cfg(unix)]
    #[test]
    fn abort_on_panic_ends_the_process_from_any_thread() {
        if is_child() {
            abort_on_panic();
            let _ = std::thread::spawn(|| panic!("injected crash")).join();
            return;
        }
        let output = child("abort_on_panic_ends_the_process_from_any_thread");
        assert_aborted(&output, "injected crash");
    }

    #[test]
    fn only_the_main_thread_is_fatal_to_the_server() {
        if is_child() {
            abort_on_main_thread_panic();
            assert!(std::thread::spawn(|| panic!("injected crash"))
                .join()
                .is_err());
            return;
        }
        let output = child("only_the_main_thread_is_fatal_to_the_server");
        assert!(output.status.success());
    }

    #[cfg(unix)]
    #[test]
    fn untrusted_state_ends_the_process_at_the_next_lock() {
        if is_child() {
            let state = Arc::new(Mutex::restart_after_crash("test state", ()));
            crash_while(&state, |state| {
                let _guard = state.lock().unwrap();
                panic!("injected crash");
            });
            drop(state.lock());
            return;
        }
        let output = child("untrusted_state_ends_the_process_at_the_next_lock");
        assert_aborted(&output, "The test state cannot be trusted after a crash");
    }
}
