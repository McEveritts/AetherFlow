use af_models::secret_zeroize::SecretString;
use rusqlite::{params, Connection, OptionalExtension};
use std::fmt;

use crate::crypto::{decrypt_key, encrypt_key};
use crate::pool::{get_read_conn, DB_POOL, DB_READ_POOL};
use crate::schema::ensure_column;

pub const GOOGLE_OAUTH_CONFIG_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS google_oauth_config (
        id INTEGER PRIMARY KEY DEFAULT 1 CHECK (id = 1),
        client_id TEXT NOT NULL DEFAULT '',
        client_secret TEXT NOT NULL DEFAULT '',
        redirect_uri TEXT NOT NULL DEFAULT '',
        allowed_emails TEXT NOT NULL DEFAULT '',
        allowed_domains TEXT NOT NULL DEFAULT '',
        updated_at DATETIME DEFAULT CURRENT_TIMESTAMP
    );
";

/// Stored Google sign-in relying-party configuration.
///
/// Implements a manual `fmt::Debug` that redacts `client_secret`.
#[derive(Clone, PartialEq, Eq)]
pub struct GoogleOAuthStoredConfig {
    pub client_id: String,
    pub client_secret: SecretString,
    pub redirect_uri: String,
    pub allowed_emails: String,
    pub allowed_domains: String,
    pub updated_at: String,
}

impl fmt::Debug for GoogleOAuthStoredConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secret_state = if self.client_secret.is_empty() {
            "<unset>"
        } else {
            "[REDACTED]"
        };
        f.debug_struct("GoogleOAuthStoredConfig")
            .field("client_id", &self.client_id)
            .field("client_secret", &secret_state)
            .field("redirect_uri", &self.redirect_uri)
            .field("allowed_emails", &self.allowed_emails)
            .field("allowed_domains", &self.allowed_domains)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

/// Resolution result for the SQLite `google_oauth_config` singleton row.
#[derive(Clone, PartialEq, Eq)]
pub enum StoredGoogleOAuth {
    Unconfigured,
    Configured(GoogleOAuthStoredConfig),
    SecretDecryptFailed {
        client_id: String,
        redirect_uri: String,
        allowed_emails: String,
        allowed_domains: String,
    },
}

impl fmt::Debug for StoredGoogleOAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unconfigured => f.write_str("StoredGoogleOAuth::Unconfigured"),
            Self::Configured(cfg) => f.debug_tuple("Configured").field(cfg).finish(),
            Self::SecretDecryptFailed {
                client_id,
                redirect_uri,
                allowed_emails,
                allowed_domains,
            } => f
                .debug_struct("SecretDecryptFailed")
                .field("client_id", client_id)
                .field("redirect_uri", redirect_uri)
                .field("allowed_emails", allowed_emails)
                .field("allowed_domains", allowed_domains)
                .finish(),
        }
    }
}

#[derive(Debug)]
pub enum SaveGoogleOAuthError {
    SecretRequired,
    Storage(anyhow::Error),
}

impl fmt::Display for SaveGoogleOAuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SecretRequired => {
                f.write_str("Google OAuth client secret is required when none is saved")
            }
            Self::Storage(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for SaveGoogleOAuthError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::SecretRequired => None,
            Self::Storage(err) => Some(err.root_cause()),
        }
    }
}

impl From<anyhow::Error> for SaveGoogleOAuthError {
    fn from(err: anyhow::Error) -> Self {
        Self::Storage(err)
    }
}

impl From<rusqlite::Error> for SaveGoogleOAuthError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Storage(err.into())
    }
}

/// Ensures `google_oauth_config` and all expected columns exist on `conn`.
pub fn ensure_google_oauth_schema_invariants(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(GOOGLE_OAUTH_CONFIG_SCHEMA)?;
    for (column, ddl) in [
        ("client_id", "TEXT NOT NULL DEFAULT ''"),
        ("client_secret", "TEXT NOT NULL DEFAULT ''"),
        ("redirect_uri", "TEXT NOT NULL DEFAULT ''"),
        ("allowed_emails", "TEXT NOT NULL DEFAULT ''"),
        ("allowed_domains", "TEXT NOT NULL DEFAULT ''"),
        ("updated_at", "DATETIME DEFAULT CURRENT_TIMESTAMP"),
    ] {
        ensure_column(conn, "google_oauth_config", column, ddl)?;
    }
    Ok(())
}

/// Loads and decrypts the persisted Google OAuth configuration from `conn`.
///
/// Fails closed with [`StoredGoogleOAuth::SecretDecryptFailed`] if a saved secret is missing or
/// fails AES-256-GCM decryption so callers never silently mix environment credentials with a
/// partially persisted or corrupted database row.
pub fn load_google_oauth_config_in_conn(conn: &Connection) -> anyhow::Result<StoredGoogleOAuth> {
    let has_table: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'google_oauth_config')",
        [],
        |r| r.get(0),
    )?;
    if !has_table {
        return Ok(StoredGoogleOAuth::Unconfigured);
    }

    let row: Option<(String, String, String, String, String, String)> = conn
        .query_row(
            "SELECT COALESCE(client_id, ''), COALESCE(client_secret, ''), COALESCE(redirect_uri, ''), \
             COALESCE(allowed_emails, ''), COALESCE(allowed_domains, ''), COALESCE(updated_at, '') \
             FROM google_oauth_config WHERE id = 1",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .optional()?;

    let Some((client_id, raw_secret, redirect_uri, allowed_emails, allowed_domains, updated_at)) =
        row
    else {
        return Ok(StoredGoogleOAuth::Unconfigured);
    };

    if client_id.trim().is_empty()
        && raw_secret.trim().is_empty()
        && redirect_uri.trim().is_empty()
    {
        return Ok(StoredGoogleOAuth::Unconfigured);
    }

    if raw_secret.trim().is_empty() {
        return Ok(StoredGoogleOAuth::SecretDecryptFailed {
            client_id,
            redirect_uri,
            allowed_emails,
            allowed_domains,
        });
    }

    let decrypted = match decrypt_key(&raw_secret) {
        Ok(plain) => SecretString::new(plain),
        Err(err) => {
            tracing::warn!(
                error = %err,
                "Failed to decrypt stored Google OAuth client secret; failing closed"
            );
            return Ok(StoredGoogleOAuth::SecretDecryptFailed {
                client_id,
                redirect_uri,
                allowed_emails,
                allowed_domains,
            });
        }
    };

    if decrypted.is_empty() {
        return Ok(StoredGoogleOAuth::SecretDecryptFailed {
            client_id,
            redirect_uri,
            allowed_emails,
            allowed_domains,
        });
    }

    Ok(StoredGoogleOAuth::Configured(GoogleOAuthStoredConfig {
        client_id,
        client_secret: decrypted,
        redirect_uri,
        allowed_emails,
        allowed_domains,
        updated_at,
    }))
}

/// Loads the persisted Google OAuth configuration from the active read pool, returning
/// `Ok(None)` when the database pool has not been initialized yet.
pub fn load_google_oauth_config() -> anyhow::Result<Option<StoredGoogleOAuth>> {
    let pool_ready = {
        let write_ready = DB_POOL.read().unwrap_or_else(|e| e.into_inner()).is_some();
        let read_ready = DB_READ_POOL
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_some();
        write_ready || read_ready
    };
    if !pool_ready {
        return Ok(None);
    }
    let conn = get_read_conn()?;
    load_google_oauth_config_in_conn(&conn).map(Some)
}

/// Saves or updates the singleton Google OAuth configuration inside an active transaction.
///
/// Returns `Ok(true)` if a new client secret was stored, or `Ok(false)` if the existing valid
/// encrypted secret was retained. Returns [`SaveGoogleOAuthError::SecretRequired`] when no
/// replacement secret is supplied and no decryptable secret exists in SQLite.
pub fn save_google_oauth_config_in_tx(
    tx: &Connection,
    client_id: &str,
    new_client_secret: Option<&str>,
    redirect_uri: &str,
    allowed_emails: &str,
    allowed_domains: &str,
) -> Result<bool, SaveGoogleOAuthError> {
    let provided = new_client_secret.filter(|s| !s.is_empty());
    let (stored_secret, secret_replaced) = if let Some(raw_secret) = provided {
        let encrypted = encrypt_key(raw_secret).map_err(SaveGoogleOAuthError::Storage)?;
        (encrypted, true)
    } else {
        let existing: Option<String> = tx
            .query_row(
                "SELECT COALESCE(client_secret, '') FROM google_oauth_config WHERE id = 1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let Some(existing) = existing.filter(|s| !s.trim().is_empty()) else {
            return Err(SaveGoogleOAuthError::SecretRequired);
        };
        let decrypted = decrypt_key(&existing)
            .map(SecretString::new)
            .map_err(|_| SaveGoogleOAuthError::SecretRequired)?;
        if decrypted.is_empty() {
            return Err(SaveGoogleOAuthError::SecretRequired);
        }
        (existing, false)
    };

    tx.execute(
        "INSERT INTO google_oauth_config \
         (id, client_id, client_secret, redirect_uri, allowed_emails, allowed_domains, updated_at) \
         VALUES (1, ?1, ?2, ?3, ?4, ?5, CURRENT_TIMESTAMP) \
         ON CONFLICT(id) DO UPDATE SET \
             client_id = excluded.client_id, \
             client_secret = excluded.client_secret, \
             redirect_uri = excluded.redirect_uri, \
             allowed_emails = excluded.allowed_emails, \
             allowed_domains = excluded.allowed_domains, \
             updated_at = CURRENT_TIMESTAMP",
        params![
            client_id,
            stored_secret,
            redirect_uri,
            allowed_emails,
            allowed_domains,
        ],
    )?;

    Ok(secret_replaced)
}

/// Removes the persisted Google OAuth configuration row, returning `Ok(true)` if a row existed.
pub fn clear_google_oauth_config_in_tx(tx: &Connection) -> anyhow::Result<bool> {
    let has_table: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'google_oauth_config')",
        [],
        |r| r.get(0),
    )?;
    if !has_table {
        return Ok(false);
    }
    let deleted = tx.execute("DELETE FROM google_oauth_config WHERE id = 1", [])?;
    Ok(deleted > 0)
}
