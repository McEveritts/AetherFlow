//! Keeps "the server did not answer" apart from "you are signed out".
//!
//! An unanswered session check changes nothing about the account: the page stays
//! where it is, the shell stays hidden while the identity is unconfirmed, and the
//! check repeats until the server either confirms the session or refuses it.
//! An answer that names no account, such as a maintenance page, counts as none.
use super::{session::confirmed_session_identity, AppContext};
use af_web_core::{
    api::{auth_revalidation_pending, invalid_response, ApiClient, ApiError},
    models::User,
    ws::backoff_delay,
};
use futures::future::{select, Either};
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use wasm_bindgen_futures::spawn_local;

/// Longer than any healthy answer, shorter than a proxy's own 60 s limit.
const CHECK_TIMEOUT_MS: u32 = 20_000;

/// Session checks in a row that did not settle who is signed in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UnansweredChecks {
    pub count: u32,
    /// Something answered the last check, but not in a form this page can read.
    pub unreadable: bool,
}

/// Only the API can end a session: 401, or 403 with one of its error codes (a
/// suspended account). A proxy's own 403 page carries no code.
pub(super) fn ends_session(error: &ApiError) -> bool {
    error.status == 401 || (error.status == 403 && error.code.is_some())
}

/// Ask the server who is signed in. `probe` neither rotates cookies nor
/// broadcasts an expired session.
pub(super) async fn request_session(probe: bool) -> Result<User, ApiError> {
    let request = async {
        if probe {
            ApiClient.probe_session().await
        } else {
            ApiClient.get_typed("/api/v1/auth/session").await
        }
    };
    match select(Box::pin(request), TimeoutFuture::new(CHECK_TIMEOUT_MS)).await {
        Either::Left((answer, _)) => answer.and_then(named_account),
        Either::Right(_) => Err(ApiError {
            status: 0,
            code: Some("TIMEOUT".into()),
            message: "The server did not answer in time".into(),
        }),
    }
}

/// Every field of a user has a default, so any JSON object decodes as one. During a
/// revalidation the caller signs out instead: the cookie may be someone else's.
fn named_account(user: User) -> Result<User, ApiError> {
    if confirmed_session_identity(&user) || auth_revalidation_pending() {
        Ok(user)
    } else {
        Err(invalid_response("no account"))
    }
}

impl AppContext {
    /// The last session check got no answer and another one is due.
    pub fn server_unreachable(self) -> bool {
        self.unanswered_checks.get().count > 0
    }

    /// Repeat an unanswered check after a growing delay. The caller leaves
    /// `auth_loading` and the revalidation gate as they are, so nothing that
    /// belongs to an account runs before a check confirms who is signed in.
    pub(super) fn retry_session_later(self, error: &ApiError) {
        let count = self.unanswered_checks.get_untracked().count + 1;
        self.unanswered_checks.set(UnansweredChecks {
            count,
            unreadable: (200..300).contains(&error.status),
        });
        let delay = backoff_delay(count - 1, js_sys::Math::random());
        spawn_local(async move {
            TimeoutFuture::new(delay as u32).await;
            // Another check has been answered, or has failed and set its own timer.
            let current = self.unanswered_checks.try_get_untracked();
            if current.is_some_and(|checks| checks.count == count) {
                self.refresh_session();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{ends_session, named_account};
    use af_web_core::{
        api::{ApiError, INVALID_RESPONSE},
        models::User,
    };

    #[test]
    fn only_an_answer_from_the_api_ends_the_session() {
        let error = |status, code: Option<&str>| ApiError {
            status,
            code: code.map(str::to_string),
            message: String::new(),
        };
        for (status, code) in [
            (401, None),
            (401, Some("UNAUTHORIZED")),
            // A revalidation answered without an identity must not be retried
            // into the previous account's shell.
            (401, Some("SESSION_UNCONFIRMED")),
            (403, Some("ACCOUNT_SUSPENDED")),
        ] {
            assert!(ends_session(&error(status, code)), "{status} {code:?}");
        }
        for (status, code) in [
            (0, None),
            (0, Some("TIMEOUT")),
            (200, None), // An HTML page served in place of the API.
            (200, Some(INVALID_RESPONSE)),
            (403, None),
            (404, None),
            (429, Some("RATE_LIMITED")),
            (500, Some("INTERNAL_ERROR")),
            (502, None),
            (503, Some("SESSION_UNAVAILABLE")),
            (504, None),
        ] {
            assert!(!ends_session(&error(status, code)), "{status} {code:?}");
        }
    }

    #[test]
    fn a_success_that_names_no_account_is_not_a_session() {
        let page: User = serde_json::from_str(r#"{"status":"maintenance"}"#).unwrap();
        let error = named_account(page).unwrap_err();
        assert_eq!(error.code.as_deref(), Some(INVALID_RESPONSE));
        assert!(!ends_session(&error));
        for account in [r#"{"id":7}"#, r#"{"username":"alice"}"#] {
            let account: User = serde_json::from_str(account).unwrap();
            assert_eq!(named_account(account.clone()), Ok(account));
        }
    }
}
