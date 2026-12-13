//! The Google OAuth *client* (client ID + client secret) in the operating system's credential store.
//!
//! Before this module the client had to be typed into `config.toml` or exported as
//! environment variables, which left the secret in a plain file. Now the app asks for it
//! once, stores it in the system credential store next to the refresh token, and never writes it to disk.
//!
//! Lookup order (see [`choose`]): environment variables, then the keyring, then a legacy
//! `[oauth]` section of `config.toml`. A legacy section is moved into the keyring on first
//! start and then removed from the file by the caller.
//!
//! **One client per account.** A refresh token only works with the OAuth client that issued
//! it, and different accounts may need different clients (say, a personal Google Cloud
//! project for one and a work project for another). So the client an account signed in
//! with is remembered *for that account* (`oauth-client:<email>` in the keyring, see
//! [`save_for`]) and [`resolve_for`] prefers it. The shared entry above stays as the
//! default offered for the next sign-in and as the fallback for accounts that have no
//! entry of their own (every account from before this existed).

use serde::{Deserialize, Serialize};

use super::auth::OAuthClient;
use super::token_store::{blocking, from_keyring, SERVICE};
use crate::errors::Result;

/// Keyring "user" of the entry. Refresh tokens use an e-mail address here, which always
/// contains `@`, so the two kinds of entry can never collide.
const ENTRY_USER: &str = "oauth-client";
/// Prefix of the per-account entries: `oauth-client:<lower-case email>`.
const ACCOUNT_PREFIX: &str = "oauth-client:";
const CLIENT_ID_SUFFIX: &str = ".apps.googleusercontent.com";

#[derive(Serialize, Deserialize)]
struct Stored {
    client_id: String,
    #[serde(default)]
    client_secret: String,
}

/// Where the client in use came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientSource {
    /// The client this particular account signed in with.
    Account,
    Environment,
    Keyring,
    ConfigFile,
}

/// Outcome of the start-up lookup.
#[derive(Debug)]
pub struct Resolved {
    pub client: Option<OAuthClient>,
    pub source: Option<ClientSource>,
    /// A legacy `config.toml` client was copied into the keyring.
    pub migrated: bool,
    /// The keyring itself could not be used (locked, not running…); user-readable.
    pub keyring_problem: Option<String>,
    /// The caller should blank the `[oauth]` section of `config.toml`: the keyring now
    /// holds the credentials, so the plain-text copy is redundant.
    pub scrub_config_file: bool,
}

// ---- pure helpers (unit-tested) -------------------------------------------------------

fn encode(client: &OAuthClient) -> Option<String> {
    serde_json::to_string(&Stored {
        client_id: client.client_id.clone(),
        client_secret: client.client_secret.clone().unwrap_or_default(),
    })
    .ok()
}

fn decode(text: &str) -> Option<OAuthClient> {
    let stored: Stored = serde_json::from_str(text).ok()?;
    let client_id = stored.client_id.trim().to_owned();
    if client_id.is_empty() {
        return None;
    }
    let secret = stored.client_secret.trim();
    Some(OAuthClient {
        client_id,
        client_secret: (!secret.is_empty()).then(|| secret.to_owned()),
    })
}

/// Checks what the user typed. The error is shown verbatim next to the form.
pub fn validate(client_id: &str, client_secret: &str) -> std::result::Result<OAuthClient, String> {
    let id = client_id.trim();
    let secret = client_secret.trim();
    if id.is_empty() {
        return Err("Paste the client ID from the Google Cloud Console.".to_owned());
    }
    if id.chars().any(char::is_whitespace) || !id.ends_with(CLIENT_ID_SUFFIX) {
        return Err(format!(
            "That doesn't look like a client ID. It ends with “{CLIENT_ID_SUFFIX}” and has no \
             spaces."
        ));
    }
    if secret.is_empty() {
        return Err(
            "Paste the client secret too; Google requires it for Desktop app clients.".to_owned(),
        );
    }
    if secret.chars().any(char::is_whitespace) {
        return Err("The client secret must not contain spaces or line breaks.".to_owned());
    }
    Ok(OAuthClient {
        client_id: id.to_owned(),
        client_secret: Some(secret.to_owned()),
    })
}

/// Picks the client to use: environment, then keyring, then the legacy file.
pub fn choose(
    env: Option<OAuthClient>,
    stored: Option<OAuthClient>,
    file: Option<OAuthClient>,
) -> Option<(OAuthClient, ClientSource)> {
    env.map(|c| (c, ClientSource::Environment))
        .or_else(|| stored.map(|c| (c, ClientSource::Keyring)))
        .or_else(|| file.map(|c| (c, ClientSource::ConfigFile)))
}

// ---- keyring access --------------------------------------------------------------------

pub async fn save(client: &OAuthClient) -> Result<()> {
    let json = encode(client).ok_or(crate::errors::AppError::Decode)?;
    blocking(move || {
        crate::secret_store::entry(SERVICE, ENTRY_USER)
            .and_then(|entry| entry.set_password(&json))
            .map_err(from_keyring)
    })
    .await
}

pub async fn load() -> Result<Option<OAuthClient>> {
    blocking(|| {
        let entry = crate::secret_store::entry(SERVICE, ENTRY_USER).map_err(from_keyring)?;
        match entry.get_password() {
            Ok(text) => Ok(decode(&text)),
            Err(crate::secret_store::Error::NoEntry) => Ok(None),
            Err(error) => Err(from_keyring(error)),
        }
    })
    .await
}

pub async fn delete() -> Result<()> {
    blocking(|| {
        let entry = crate::secret_store::entry(SERVICE, ENTRY_USER).map_err(from_keyring)?;
        match entry.delete_credential() {
            Ok(()) | Err(crate::secret_store::Error::NoEntry) => Ok(()),
            Err(error) => Err(from_keyring(error)),
        }
    })
    .await
}

/// Keyring "user" of one account's own client entry.
fn account_user(email: &str) -> String {
    format!("{ACCOUNT_PREFIX}{}", email.trim().to_ascii_lowercase())
}

/// Remembers `client` as the OAuth client of `email` (replacing any earlier one).
pub async fn save_for(email: &str, client: &OAuthClient) -> Result<()> {
    let json = encode(client).ok_or(crate::errors::AppError::Decode)?;
    let user = account_user(email);
    blocking(move || {
        crate::secret_store::entry(SERVICE, &user)
            .and_then(|entry| entry.set_password(&json))
            .map_err(from_keyring)
    })
    .await
}

/// The client `email` signed in with, if one was stored for it.
pub async fn load_for(email: &str) -> Result<Option<OAuthClient>> {
    let user = account_user(email);
    blocking(move || {
        let entry = crate::secret_store::entry(SERVICE, &user).map_err(from_keyring)?;
        match entry.get_password() {
            Ok(text) => Ok(decode(&text)),
            Err(crate::secret_store::Error::NoEntry) => Ok(None),
            Err(error) => Err(from_keyring(error)),
        }
    })
    .await
}

/// Forgets the client stored for `email` (on sign-out).
pub async fn delete_for(email: &str) -> Result<()> {
    let user = account_user(email);
    blocking(move || {
        let entry = crate::secret_store::entry(SERVICE, &user).map_err(from_keyring)?;
        match entry.delete_credential() {
            Ok(()) | Err(crate::secret_store::Error::NoEntry) => Ok(()),
            Err(error) => Err(from_keyring(error)),
        }
    })
    .await
}

/// Like [`resolve`], but an account's own stored client wins when `email` has one.
/// Without an account (first run) or without an entry of its own it is exactly
/// [`resolve`], so accounts from before per-account clients keep working unchanged.
pub async fn resolve_for(
    email: Option<&str>,
    env: Option<OAuthClient>,
    file: Option<OAuthClient>,
) -> Resolved {
    if let Some(email) = email {
        if let Ok(Some(client)) = load_for(email).await {
            return Resolved {
                client: Some(client),
                source: Some(ClientSource::Account),
                migrated: false,
                keyring_problem: None,
                scrub_config_file: false,
            };
        }
    }
    resolve(env, file).await
}

/// Start-up lookup. `env` and `file` are read by the caller (they need no keyring).
/// A broken keyring never blocks sign-in when the environment or a legacy file already
/// supplies a client; it is reported through [`Resolved::keyring_problem`] instead.
pub async fn resolve(env: Option<OAuthClient>, file: Option<OAuthClient>) -> Resolved {
    let (stored, keyring_problem) = match load().await {
        Ok(stored) => (stored, None),
        Err(error) => {
            tracing::warn!("could not read the OAuth client from the keyring");
            (None, Some(error.user_message()))
        }
    };
    let had_file = file.is_some();
    let Some((client, source)) = choose(env, stored, file) else {
        return Resolved {
            client: None,
            source: None,
            migrated: false,
            keyring_problem,
            scrub_config_file: false,
        };
    };

    let mut migrated = false;
    if source == ClientSource::ConfigFile && keyring_problem.is_none() {
        match save(&client).await {
            Ok(()) => migrated = true,
            Err(_) => tracing::warn!("could not move the OAuth client into the keyring"),
        }
    }
    Resolved {
        scrub_config_file: had_file && (migrated || source == ClientSource::Keyring),
        client: Some(client),
        source: Some(source),
        migrated,
        keyring_problem,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(id: &str, secret: Option<&str>) -> OAuthClient {
        OAuthClient {
            client_id: id.to_owned(),
            client_secret: secret.map(str::to_owned),
        }
    }

    #[test]
    fn encode_and_decode_round_trip() {
        let c = client("abc.apps.googleusercontent.com", Some("GOCSPX-secret"));
        assert_eq!(decode(&encode(&c).unwrap()), Some(c));
        let no_secret = client("abc.apps.googleusercontent.com", None);
        assert_eq!(decode(&encode(&no_secret).unwrap()), Some(no_secret));
    }

    #[test]
    fn decode_rejects_garbage_and_blank_ids() {
        assert_eq!(decode("not json"), None);
        assert_eq!(decode(r#"{"client_id":"  ","client_secret":"x"}"#), None);
        assert_eq!(
            decode(r#"{"client_id":"a.apps.googleusercontent.com"}"#)
                .unwrap()
                .client_secret,
            None
        );
    }

    #[test]
    fn validate_trims_and_checks_the_shape() {
        let ok = validate("  123-abc.apps.googleusercontent.com\n", " GOCSPX-xyz ").unwrap();
        assert_eq!(ok.client_id, "123-abc.apps.googleusercontent.com");
        assert_eq!(ok.client_secret.as_deref(), Some("GOCSPX-xyz"));

        assert!(validate("", "s").is_err());
        assert!(validate("just-some-text", "s").is_err());
        assert!(validate("a b.apps.googleusercontent.com", "s").is_err());
        assert!(validate("a.apps.googleusercontent.com", "").is_err());
        assert!(validate("a.apps.googleusercontent.com", "two words").is_err());
    }

    #[test]
    fn account_entries_are_per_account_and_never_collide_with_other_entries() {
        assert_eq!(
            account_user("  Me@Example.com "),
            account_user("me@example.com")
        );
        assert_ne!(account_user("a@example.com"), account_user("b@example.com"));
        // Not the shared client entry, and not a bare e-mail (the refresh-token entry).
        assert_ne!(account_user("a@example.com"), ENTRY_USER);
        assert!(account_user("a@example.com").starts_with(ACCOUNT_PREFIX));
    }

    #[test]
    fn precedence_is_environment_then_keyring_then_file() {
        let (e, k, f) = (client("e", None), client("k", None), client("f", None));
        let pick =
            |env: Option<&OAuthClient>, st: Option<&OAuthClient>, fi: Option<&OAuthClient>| {
                choose(env.cloned(), st.cloned(), fi.cloned()).map(|(c, s)| (c.client_id, s))
            };
        assert_eq!(
            pick(Some(&e), Some(&k), Some(&f)),
            Some(("e".into(), ClientSource::Environment))
        );
        assert_eq!(
            pick(None, Some(&k), Some(&f)),
            Some(("k".into(), ClientSource::Keyring))
        );
        assert_eq!(
            pick(None, None, Some(&f)),
            Some(("f".into(), ClientSource::ConfigFile))
        );
        assert_eq!(pick(None, None, None), None);
    }
}
