//! Credentials (`docs/PLATFORMS.md`, Rust core: sources and transports;
//! Website transport, Sign-in).
//!
//! One store for every secret: the vault keeps each namespace as one record
//! encrypted with the Windows user's key (DPAPI). API tokens and Website
//! sessions are typed views of the vault, one namespace per adapter and mode.
//! The OAuth loopback kit signs an API mode in; a [`WebsiteSigninFlow`]
//! signs a Website mode in. No token and no cookie value leaves this module in
//! an event, a log line or an `Account`.

mod dpapi;
mod edge;
pub mod oauth;
mod vault;
pub mod website;

pub use edge::{installed_edge, EdgeSignin};
pub use vault::Vault;

use crate::adapter::{AccountRole, ApiSignin, SourceMode, WebsiteSignin};
use crate::error::{CoreError, CoreErrorCode};
use crate::handle::Account;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

/// The account a credential belongs to, as the platform names it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountName {
    pub id: String,
    pub name: String,
}

/// An API mode credential.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiToken {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    /// Expiry as Unix seconds, when the provider gives one.
    #[serde(default)]
    pub expires_at: Option<u64>,
    #[serde(default)]
    pub scopes: Vec<String>,
    /// Set by the adapter once it asked the platform who signed in.
    #[serde(default)]
    pub account: Option<AccountName>,
}

/// The debug form never shows a secret.
impl std::fmt::Debug for ApiToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiToken")
            .field("expires_at", &self.expires_at)
            .field("scopes", &self.scopes)
            .field("account", &self.account)
            .finish_non_exhaustive()
    }
}

/// The user's app at an API provider: the client id and, for a provider that
/// asks for one, the client secret. The user enters them in Settings; they
/// live only in the vault.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthClient {
    pub client_id: String,
    #[serde(default)]
    pub client_secret: Option<String>,
    /// The token service of the built-in client. It holds the client secret,
    /// so code exchange and renewal go there instead of to the provider.
    #[serde(skip)]
    pub token_service: Option<&'static str>,
}

/// The public data of a client the application ships.
#[derive(Clone, Copy)]
pub struct PublicClient {
    pub adapter_id: &'static str,
    pub client_id: Option<&'static str>,
    pub token_service: Option<&'static str>,
}

impl OAuthClient {
    /// The secret, when one is stored and not blank.
    pub fn secret(&self) -> Option<&str> {
        self.client_secret
            .as_deref()
            .filter(|secret| !secret.trim().is_empty())
    }
}

/// The debug form never shows the secret.
impl std::fmt::Debug for OAuthClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthClient")
            .field("has_secret", &self.secret().is_some())
            .finish()
    }
}

/// One website cookie.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    /// Expiry as Unix seconds; `None` for a session cookie.
    #[serde(default)]
    pub expires: Option<u64>,
    #[serde(default)]
    pub secure: bool,
    #[serde(default)]
    pub http_only: bool,
}

impl std::fmt::Debug for Cookie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cookie")
            .field("name", &self.name)
            .field("domain", &self.domain)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

/// A Website mode credential: the cookies of one signed-in account.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebsiteSession {
    #[serde(default)]
    pub account: Option<AccountName>,
    pub cookies: Vec<Cookie>,
}

/// The Website sign-in contract: the installed browser with the app's own
/// profile opens the sign-in address, the user signs in, and the flow returns
/// the cookies of the cookie domain. Dropping the future cancels it.
pub trait WebsiteSigninFlow: Send + Sync {
    /// Clear the login held by the browser before removing the vault entry.
    fn sign_out(
        &self,
        signin: WebsiteSignin,
    ) -> Pin<Box<dyn Future<Output = Result<(), CoreError>> + Send + '_>>;

    fn sign_in(
        &self,
        adapter_id: &str,
        signin: WebsiteSignin,
    ) -> Pin<Box<dyn Future<Output = Result<WebsiteSession, CoreError>> + Send>>;
}

/// The vault namespace of one adapter and mode, for example `api.<id>`.
fn namespace(adapter_id: &str, mode: SourceMode) -> String {
    format!("{}.{adapter_id}", mode.as_str())
}

/// The vault namespace of one API account: `api.<id>` for the `main`
/// account, so a record written before roles existed reads as `main`, and
/// `api.<id>.<role>` for another role.
fn api_namespace(adapter_id: &str, role: AccountRole) -> String {
    match role {
        AccountRole::Main => namespace(adapter_id, SourceMode::Api),
        role => format!(
            "{}.{}",
            namespace(adapter_id, SourceMode::Api),
            role.as_str()
        ),
    }
}

/// Read an account namespace back into its mode, adapter and role. Other
/// namespaces (an API client) are not accounts.
fn account_of(name: &str) -> Option<(SourceMode, String, AccountRole)> {
    let mut parts = name.split('.');
    let mode = SourceMode::from_name(parts.next()?)?;
    let adapter_id = parts.next().filter(|id| !id.is_empty())?.to_string();
    let role = match parts.next() {
        None => AccountRole::Main,
        Some(role) if mode == SourceMode::Api => match AccountRole::from_name(role)? {
            AccountRole::Main => return None,
            role => role,
        },
        Some(_) => return None,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((mode, adapter_id, role))
}

/// The vault namespace of an adapter's API client, `client.<id>`.
fn client_namespace(adapter_id: &str) -> String {
    format!("client.{adapter_id}")
}

fn read<T: serde::de::DeserializeOwned>(vault: &Vault, name: &str) -> Result<Option<T>, CoreError> {
    match vault.get(name)? {
        Some(value) => serde_json::from_value(value)
            .map(Some)
            .map_err(|_| CoreError::new(CoreErrorCode::CredentialIo)),
        None => Ok(None),
    }
}

fn write<T: Serialize>(vault: &Vault, name: &str, record: &T) -> Result<(), CoreError> {
    let value =
        serde_json::to_value(record).map_err(|_| CoreError::new(CoreErrorCode::CredentialIo))?;
    vault.put(name, &value)
}

/// Typed access to the vault: API tokens and Website sessions. Cloning shares
/// the one vault.
#[derive(Clone)]
pub struct Credentials {
    vault: Arc<Vault>,
    defaults: Arc<Vault>,
    public_clients: &'static [PublicClient],
}

impl Credentials {
    /// The credentials of a profile, in `<profile>/vault`.
    pub fn open(profile: &Path) -> Self {
        Self {
            vault: Arc::new(Vault::open(&profile.join("vault"))),
            defaults: Arc::new(Vault::open(&profile.join("defaults/vault"))),
            public_clients: &[],
        }
    }

    /// The API token of one account role.
    pub fn api_token(
        &self,
        adapter_id: &str,
        role: AccountRole,
    ) -> Result<Option<ApiToken>, CoreError> {
        read(&self.vault, &api_namespace(adapter_id, role))
    }

    /// The API token of one account role, renewed first when it expires
    /// within [`oauth::RENEW_BEFORE`] and has a refresh token. The renewed
    /// token is stored only while the stored one is still the old token, so a
    /// sign-out or a new sign-in during the renewal wins.
    pub async fn fresh_api_token(
        &self,
        adapter_id: &str,
        role: AccountRole,
        signin: ApiSignin,
    ) -> Result<Option<ApiToken>, CoreError> {
        let Some(token) = self.api_token(adapter_id, role)? else {
            return Ok(None);
        };
        if !oauth::needs_renewal(&token) {
            return Ok(Some(token));
        }
        let client = self
            .oauth_client(adapter_id)?
            .ok_or_else(|| CoreError::new(CoreErrorCode::ClientIdMissing))?;
        let renewed = oauth::refresh(signin, &client, &token)
            .await
            .inspect_err(|error| {
                log::warn!(
                    "code=token_refresh adapter={adapter_id} role={} reason={} status={}",
                    role.as_str(),
                    error.code.as_str(),
                    crate::logging::http_status(error)
                );
            })?;
        let stored = self
            .vault
            .update(&api_namespace(adapter_id, role), |stored| {
                stored
                    .and_then(|stored| serde_json::from_value::<ApiToken>(stored).ok())
                    .filter(|stored| stored.access_token == token.access_token)
                    .ok_or_else(|| CoreError::new(CoreErrorCode::SessionMissing))?;
                serde_json::to_value(&renewed)
                    .map_err(|_| CoreError::new(CoreErrorCode::CredentialIo))
            });
        match stored {
            Ok(()) => {
                log::info!(
                    "code=token_refresh adapter={adapter_id} role={} result=stored",
                    role.as_str()
                );
                Ok(Some(renewed))
            }
            Err(error) if error.code == CoreErrorCode::SessionMissing => {
                self.api_token(adapter_id, role)
            }
            Err(error) => Err(error),
        }
    }

    pub fn set_api_token(
        &self,
        adapter_id: &str,
        role: AccountRole,
        token: &ApiToken,
    ) -> Result<(), CoreError> {
        write(&self.vault, &api_namespace(adapter_id, role), token)
    }

    /// Name the account of a stored API token, only while the stored token
    /// is still `access_token`: a check that ends after a sign-out or a new
    /// sign-in writes nothing. True when written.
    pub fn name_api_account(
        &self,
        adapter_id: &str,
        role: AccountRole,
        access_token: &str,
        account: &AccountName,
    ) -> Result<bool, CoreError> {
        let mut current = false;
        let result = self
            .vault
            .update(&api_namespace(adapter_id, role), |stored| {
                let mut token: ApiToken = stored
                    .and_then(|stored| serde_json::from_value(stored).ok())
                    .filter(|token: &ApiToken| token.access_token == access_token)
                    .ok_or_else(|| CoreError::new(CoreErrorCode::SessionMissing))?;
                current = true;
                token.account = Some(account.clone());
                serde_json::to_value(&token)
                    .map_err(|_| CoreError::new(CoreErrorCode::CredentialIo))
            });
        match result {
            Ok(()) => Ok(true),
            Err(_) if !current => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub fn website_session(&self, adapter_id: &str) -> Result<Option<WebsiteSession>, CoreError> {
        read(&self.vault, &namespace(adapter_id, SourceMode::Website))
    }

    pub fn set_website_session(
        &self,
        adapter_id: &str,
        session: &WebsiteSession,
    ) -> Result<(), CoreError> {
        write(
            &self.vault,
            &namespace(adapter_id, SourceMode::Website),
            session,
        )
    }

    /// Only public identifiers can be included in the distributed application.
    pub fn set_public_clients(&mut self, clients: &'static [PublicClient]) {
        self.public_clients = clients;
    }

    pub fn oauth_client(&self, adapter_id: &str) -> Result<Option<OAuthClient>, CoreError> {
        let public = self
            .public_clients
            .iter()
            .find(|client| client.adapter_id == adapter_id);
        let saved = match self.custom_client(adapter_id)? {
            Some(client) => Some(client),
            None => read(&self.defaults, &client_namespace(adapter_id))?,
        };
        let Some(public) = public else {
            return Ok(saved);
        };
        let Some(id) = public.client_id.filter(|id| !id.is_empty()) else {
            return Ok(saved);
        };
        if let Some(client) = saved {
            // Only a secretless copy of our own ID may use the built-in exchange.
            if client.client_id != id || client.secret().is_some() {
                return Ok(Some(client));
            }
        }
        Ok(Some(OAuthClient {
            client_id: id.into(),
            client_secret: None,
            token_service: public.token_service.filter(|address| !address.is_empty()),
        }))
    }

    pub(crate) fn custom_client(&self, adapter_id: &str) -> Result<Option<OAuthClient>, CoreError> {
        read(&self.vault, &client_namespace(adapter_id))
    }

    pub fn set_oauth_client(
        &self,
        adapter_id: &str,
        client: &OAuthClient,
    ) -> Result<(), CoreError> {
        write(&self.vault, &client_namespace(adapter_id), client)
    }

    pub(crate) fn remove_oauth_client(&self, adapter_id: &str) -> Result<(), CoreError> {
        self.vault.remove(&client_namespace(adapter_id)).map(|_| ())
    }

    // A closed page must not overwrite a later sign-in or undo a sign-out.
    pub(crate) fn replace_snapshot(
        &self,
        id: &str,
        previous: &mut WebsiteSession,
        cookies: Vec<Cookie>,
    ) -> Result<(), CoreError> {
        self.vault
            .update(&namespace(id, SourceMode::Website), |stored| {
                let stored = stored.ok_or_else(|| CoreError::new(CoreErrorCode::SessionMissing))?;
                let current: WebsiteSession = serde_json::from_value(stored)
                    .map_err(|_| CoreError::new(CoreErrorCode::CredentialIo))?;
                if current != *previous {
                    return Err(CoreError::new(CoreErrorCode::SessionExpired));
                }
                previous.cookies = cookies;
                serde_json::to_value(&previous)
                    .map_err(|_| CoreError::new(CoreErrorCode::CredentialIo))
            })
    }

    /// Write cookies the website renewed back into the stored session: a
    /// cookie with the same name, domain and path is replaced, a new one is
    /// added. Without a stored session this answers `session_missing`.
    pub fn renew_cookies(&self, adapter_id: &str, cookies: &[Cookie]) -> Result<(), CoreError> {
        let name = namespace(adapter_id, SourceMode::Website);
        self.vault.update(&name, |stored| {
            let stored = stored.ok_or_else(|| CoreError::new(CoreErrorCode::SessionMissing))?;
            let mut session: WebsiteSession = serde_json::from_value(stored)
                .map_err(|_| CoreError::new(CoreErrorCode::CredentialIo))?;
            for cookie in cookies {
                let same = |stored: &Cookie| {
                    stored.name == cookie.name
                        && stored.domain == cookie.domain
                        && stored.path == cookie.path
                };
                match session.cookies.iter_mut().find(|stored| same(stored)) {
                    Some(stored) => *stored = cookie.clone(),
                    None => session.cookies.push(cookie.clone()),
                }
            }
            serde_json::to_value(&session).map_err(|_| CoreError::new(CoreErrorCode::CredentialIo))
        })
    }

    /// Drop the credential of one mode and account role. Website mode has
    /// only the `main` account. True when one was stored.
    pub async fn sign_out(
        &self,
        adapter_id: &str,
        mode: SourceMode,
        role: AccountRole,
        website: Option<(&dyn WebsiteSigninFlow, WebsiteSignin)>,
    ) -> Result<bool, CoreError> {
        match mode {
            SourceMode::Api => self.vault.remove(&api_namespace(adapter_id, role)),
            SourceMode::Website if role == AccountRole::Main => {
                if self.website_session(adapter_id)?.is_none() {
                    return Ok(false);
                }
                let (flow, signin) =
                    website.ok_or_else(|| CoreError::new(CoreErrorCode::SigninBrowserMissing))?;
                flow.sign_out(signin).await?;
                self.vault.remove(&namespace(adapter_id, mode))
            }
            SourceMode::Website => Ok(false),
        }
    }

    /// Every stored credential as an account: adapter, mode, role and the
    /// account name the platform gave, never a secret.
    pub fn accounts(&self) -> Result<Vec<Account>, CoreError> {
        let mut accounts = Vec::new();
        for name in self.vault.namespaces()? {
            let Some((mode, adapter_id, role)) = account_of(&name) else {
                continue;
            };
            let account = match mode {
                SourceMode::Api => self
                    .api_token(&adapter_id, role)?
                    .and_then(|token| token.account),
                SourceMode::Website => self
                    .website_session(&adapter_id)?
                    .and_then(|session| session.account),
            };
            let account = account.unwrap_or_default();
            accounts.push(Account {
                adapter_id,
                mode,
                role,
                name: account.name,
                id: account.id,
            });
        }
        Ok(accounts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v18_client_uses_profile_default_unless_overridden() {
        let dir = crate::settings::temp_profile("default-client");
        let defaults = Credentials::open(&dir.join("defaults"));
        let local = Credentials::open(&dir);
        let standard = OAuthClient {
            client_id: "standard".into(),
            client_secret: Some("example".into()),
            token_service: None,
        };
        let custom = OAuthClient {
            client_id: "custom".into(),
            client_secret: None,
            token_service: None,
        };
        defaults.set_oauth_client("test", &standard).unwrap();
        assert!(local.oauth_client("test").unwrap().as_ref() == Some(&standard));
        local.set_oauth_client("test", &custom).unwrap();
        assert!(local.oauth_client("test").unwrap().as_ref() == Some(&custom));
        local.remove_oauth_client("test").unwrap();
        assert!(local.oauth_client("test").unwrap().as_ref() == Some(&standard));
        assert!(local.oauth_client("other").unwrap().is_none());
        let mut shipped = Credentials::open(&dir.join("clean"));
        shipped.set_public_clients(&[PublicClient {
            adapter_id: "test",
            client_id: Some("public-id"),
            token_service: Some("https://auth.test.invalid/token"),
        }]);
        assert!(shipped.custom_client("test").unwrap().is_none());
        let public = shipped.oauth_client("test").unwrap().unwrap();
        assert_eq!(public.client_id, "public-id");
        assert!(public.secret().is_none());
        assert_eq!(
            public.token_service,
            Some("https://auth.test.invalid/token")
        );
        // A pre-upgrade copy of the official ID lacks the service address.
        shipped.set_oauth_client("test", &public).unwrap();
        assert_eq!(shipped.oauth_client("test").unwrap(), Some(public.clone()));
        shipped.set_oauth_client("test", &custom).unwrap();
        assert_eq!(shipped.oauth_client("test").unwrap(), Some(custom));
        assert!(!format!("{standard:?}").contains("example"));
        let _ = std::fs::remove_dir_all(dir);
    }

    fn cookie(name: &str, value: &str) -> Cookie {
        Cookie {
            name: name.into(),
            value: value.into(),
            domain: "test.invalid".into(),
            path: "/".into(),
            expires: None,
            secure: true,
            http_only: true,
        }
    }

    #[tokio::test]
    async fn tokens_and_sessions_round_trip_and_list_as_accounts() {
        let dir = crate::settings::temp_profile("credentials-round-trip");
        let _ = std::fs::remove_dir_all(&dir);
        let credentials = Credentials::open(&dir);
        let token = ApiToken {
            access_token: "token-secret-one".into(),
            refresh_token: Some("refresh-secret-one".into()),
            expires_at: Some(1_900_000_000),
            scopes: vec!["chat:read".into()],
            account: Some(AccountName {
                id: "1".into(),
                name: "viewer_one".into(),
            }),
        };
        credentials
            .set_api_token("test", AccountRole::Main, &token)
            .unwrap();
        credentials
            .set_website_session(
                "test",
                &WebsiteSession {
                    account: None,
                    cookies: vec![cookie("auth", "cookie-secret-one")],
                },
            )
            .unwrap();
        assert_eq!(
            credentials.api_token("test", AccountRole::Main).unwrap(),
            Some(token)
        );
        let client = OAuthClient {
            client_id: "test-client".into(),
            client_secret: Some("client-secret-one".into()),
            token_service: None,
        };
        credentials.set_oauth_client("test", &client).unwrap();
        assert_eq!(credentials.oauth_client("test").unwrap(), Some(client));
        assert_eq!(credentials.oauth_client("other").unwrap(), None);

        credentials
            .renew_cookies(
                "test",
                &[cookie("auth", "cookie-secret-two"), cookie("new", "v")],
            )
            .unwrap();
        let session = credentials.website_session("test").unwrap().unwrap();
        assert_eq!(session.cookies.len(), 2);
        assert_eq!(session.cookies[0].value, "cookie-secret-two");

        let mut accounts = credentials.accounts().unwrap();
        accounts.sort_by_key(|account| account.mode.as_str());
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[0].mode, SourceMode::Api);
        assert_eq!(accounts[0].name, "viewer_one");
        assert_eq!(accounts[1].name, "");

        // Nothing in plain text on disk.
        for entry in std::fs::read_dir(dir.join("vault")).unwrap() {
            let bytes = std::fs::read(entry.unwrap().path()).unwrap();
            let text = String::from_utf8_lossy(&bytes);
            for secret in [
                "token-secret",
                "refresh-secret",
                "cookie-secret",
                "client-secret",
                "viewer_one",
            ] {
                assert!(!text.contains(secret), "{secret} on disk");
            }
        }
        assert!(!format!(
            "{:?}",
            credentials.api_token("test", AccountRole::Main).unwrap()
        )
        .contains("secret"));
        assert!(!format!("{session:?}").contains("secret"));
        let client = credentials.oauth_client("test").unwrap().unwrap();
        assert!(!format!("{client:?}").contains("client-secret"));

        assert!(credentials
            .sign_out("test", SourceMode::Api, AccountRole::Main, None)
            .await
            .unwrap());
        assert!(!credentials
            .sign_out("test", SourceMode::Api, AccountRole::Main, None)
            .await
            .unwrap());
        assert_eq!(
            credentials.api_token("test", AccountRole::Main).unwrap(),
            None
        );
        assert_eq!(
            credentials.renew_cookies("other", &[]).unwrap_err().code,
            CoreErrorCode::SessionMissing
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn named_token(access: &str, name: &str) -> ApiToken {
        ApiToken {
            access_token: access.into(),
            account: Some(AccountName {
                id: format!("id-{name}"),
                name: name.into(),
            }),
            ..ApiToken::default()
        }
    }

    /// The account name lands only on the token that was checked: never on a
    /// token signed out meanwhile, nor on one a new sign-in replaced.
    #[tokio::test]
    async fn an_account_name_lands_only_on_the_checked_token() {
        let dir = crate::settings::temp_profile("credentials-name-account");
        let _ = std::fs::remove_dir_all(&dir);
        let credentials = Credentials::open(&dir);
        let name = AccountName {
            id: "id-a".into(),
            name: "a".into(),
        };
        let main = AccountRole::Main;
        let token = ApiToken {
            access_token: "token-a".into(),
            ..ApiToken::default()
        };
        credentials.set_api_token("test", main, &token).unwrap();
        assert!(credentials
            .name_api_account("test", main, "token-a", &name)
            .unwrap());
        let stored = credentials.api_token("test", main).unwrap().unwrap();
        assert_eq!(stored.account, Some(name.clone()));

        credentials
            .sign_out("test", SourceMode::Api, main, None)
            .await
            .unwrap();
        assert!(!credentials
            .name_api_account("test", main, "token-a", &name)
            .unwrap());
        assert_eq!(credentials.api_token("test", main).unwrap(), None);

        let other = ApiToken {
            access_token: "token-b".into(),
            ..ApiToken::default()
        };
        credentials.set_api_token("test", main, &other).unwrap();
        assert!(!credentials
            .name_api_account("test", main, "token-a", &name)
            .unwrap());
        assert_eq!(credentials.api_token("test", main).unwrap(), Some(other));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two roles of one adapter are stored and read apart; signing out the
    /// bot leaves the main account; the list names each role.
    #[tokio::test]
    async fn two_roles_of_one_adapter_are_kept_apart() {
        let dir = crate::settings::temp_profile("credentials-roles");
        let _ = std::fs::remove_dir_all(&dir);
        let credentials = Credentials::open(&dir);
        let main = named_token("main-secret", "viewer_one");
        let bot = named_token("bot-secret", "viewer_two");
        credentials
            .set_api_token("test", AccountRole::Main, &main)
            .unwrap();
        credentials
            .set_api_token("test", AccountRole::Bot, &bot)
            .unwrap();
        assert_eq!(
            credentials.api_token("test", AccountRole::Main).unwrap(),
            Some(main.clone())
        );
        assert_eq!(
            credentials.api_token("test", AccountRole::Bot).unwrap(),
            Some(bot)
        );
        let mut accounts = credentials.accounts().unwrap();
        accounts.sort_by_key(|account| account.role.as_str());
        let roles: Vec<_> = accounts
            .iter()
            .map(|account| (account.role, account.name.as_str()))
            .collect();
        assert_eq!(
            roles,
            vec![
                (AccountRole::Bot, "viewer_two"),
                (AccountRole::Main, "viewer_one")
            ]
        );
        assert!(accounts.iter().all(|account| account.adapter_id == "test"));

        assert!(credentials
            .sign_out("test", SourceMode::Api, AccountRole::Bot, None)
            .await
            .unwrap());
        assert_eq!(
            credentials.api_token("test", AccountRole::Bot).unwrap(),
            None
        );
        assert_eq!(
            credentials.api_token("test", AccountRole::Main).unwrap(),
            Some(main)
        );
        assert!(!credentials
            .sign_out("test", SourceMode::Website, AccountRole::Bot, None)
            .await
            .unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A record written before roles existed (`api.<id>`) reads as `main`.
    #[test]
    fn a_record_from_before_roles_reads_as_main() {
        let dir = crate::settings::temp_profile("credentials-old-record");
        let _ = std::fs::remove_dir_all(&dir);
        let vault = Vault::open(&dir.join("vault"));
        let old = named_token("old-secret", "viewer_one");
        vault
            .put("api.test", &serde_json::to_value(&old).unwrap())
            .unwrap();
        let credentials = Credentials::open(&dir);
        assert_eq!(
            credentials.api_token("test", AccountRole::Main).unwrap(),
            Some(old)
        );
        let accounts = credentials.accounts().unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].role, AccountRole::Main);
        assert_eq!(account_of("api.test.main"), None);
        assert_eq!(account_of("website.test.bot"), None);
        assert_eq!(account_of("client.test"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two sources of one adapter share one Website session and renew
    /// different cookies at the same time: neither renewal is lost.
    #[test]
    fn concurrent_cookie_renewals_keep_both_cookies() {
        let dir = crate::settings::temp_profile("credentials-concurrent");
        let _ = std::fs::remove_dir_all(&dir);
        let credentials = Credentials::open(&dir);
        credentials
            .set_website_session(
                "test",
                &WebsiteSession {
                    account: None,
                    cookies: vec![cookie("one", "0"), cookie("two", "0")],
                },
            )
            .unwrap();
        let renewers: Vec<_> = ["one", "two"]
            .into_iter()
            .map(|name| {
                let credentials = credentials.clone();
                std::thread::spawn(move || {
                    for round in 1..=100 {
                        credentials
                            .renew_cookies("test", &[cookie(name, &round.to_string())])
                            .unwrap();
                    }
                })
            })
            .collect();
        for renewer in renewers {
            renewer.join().unwrap();
        }
        let session = credentials.website_session("test").unwrap().unwrap();
        let value = |name: &str| {
            session
                .cookies
                .iter()
                .find(|cookie| cookie.name == name)
                .map(|cookie| cookie.value.clone())
        };
        assert_eq!(session.cookies.len(), 2);
        assert_eq!(value("one").as_deref(), Some("100"));
        assert_eq!(value("two").as_deref(), Some("100"));
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[tokio::test]
    async fn a_token_near_its_expiry_is_renewed_and_stored() {
        use crate::adapter::{Loopback, OAuthGrant};
        let dir = crate::settings::temp_profile("credentials-renew");
        let _ = std::fs::remove_dir_all(&dir);
        let credentials = Credentials::open(&dir);
        let (port, server) = crate::transport::http::tests::one_shot(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 44\r\n\r\n{\"access_token\":\"renewed\",\"expires_in\":3600}",
        )
        .await;
        let token_address: &'static str =
            Box::leak(format!("http://127.0.0.1:{port}/token").into_boxed_str());
        let signin = ApiSignin {
            grant: OAuthGrant::CodePkce,
            loopback: Loopback {
                host: "127.0.0.1",
                port: 0,
                path: "/",
            },
            authorize_address: "http://127.0.0.1/authorize",
            token_address: Some(token_address),
            scopes: &[],
            authorize_params: &[],
        };
        let fresh = ApiToken {
            access_token: "still-good".into(),
            refresh_token: Some("refresh-one".into()),
            expires_at: Some(4_000_000_000),
            ..ApiToken::default()
        };
        credentials
            .set_api_token("test", AccountRole::Main, &fresh)
            .unwrap();
        let read = credentials
            .fresh_api_token("test", AccountRole::Main, signin)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(read.access_token, "still-good");

        let old = ApiToken {
            access_token: "old".into(),
            expires_at: Some(1),
            scopes: vec!["scope-one".into()],
            ..fresh
        };
        credentials
            .set_api_token("test", AccountRole::Main, &old)
            .unwrap();
        // Without the user's client the token cannot be renewed.
        let error = credentials
            .fresh_api_token("test", AccountRole::Main, signin)
            .await
            .unwrap_err();
        assert_eq!(error.code, CoreErrorCode::ClientIdMissing);
        credentials
            .set_oauth_client(
                "test",
                &OAuthClient {
                    client_id: "client-one".into(),
                    client_secret: None,
                    token_service: None,
                },
            )
            .unwrap();
        let renewed = credentials
            .fresh_api_token("test", AccountRole::Main, signin)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(renewed.access_token, "renewed");
        assert_eq!(renewed.refresh_token.as_deref(), Some("refresh-one"));
        assert_eq!(renewed.scopes, vec!["scope-one".to_string()]);
        let stored = credentials
            .api_token("test", AccountRole::Main)
            .unwrap()
            .unwrap();
        assert_eq!(stored.access_token, "renewed");
        let request = server.await.unwrap();
        assert!(request.contains("grant_type=refresh_token"));
        assert!(request.contains("refresh_token=refresh-one"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
