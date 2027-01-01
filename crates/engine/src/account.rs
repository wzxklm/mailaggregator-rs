//! 账号的添加、修改、删除和重新登录。

use std::{sync::Arc, time::Duration};

use ma_auth::{AuthorizationFlow, Platform, Provider, TokenClient, TokenSet};
use ma_mail::imap::{Credentials, ImapError};
use ma_net::{
    DialError, Dialer, Endpoint, Security, Socks5Proxy,
    discover::{Discovered, NetworkIo, discover, split_address},
};
use ma_store::{
    Account, AccountSettings, AuthKind, CredentialField, StoreError, Vault, accounts, credentials,
    folders, rusqlite::Connection,
};
use serde::Serialize;
use url::Url;
use zeroize::Zeroizing;

use crate::{Engine, EngineError, Event, broker::put_tokens, connect::open_imap};

/// 自动发现的结果，以及可用的登录方式。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Discovery {
    #[serde(flatten)]
    pub servers: Discovered,
    pub oauth: Option<OauthOption>,
    /// 能否使用密码、授权码或应用专用密码登录。
    pub password: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct OauthOption {
    pub id: String,
    pub name: String,
}

impl Engine {
    pub async fn accounts(&self) -> Result<Vec<Account>, EngineError> {
        Ok(self.shared().db.read(accounts::list).await?)
    }

    /// 根据邮箱地址查找服务器。找不到时返回 `None`，由用户手动填写。
    pub async fn discover(
        &self,
        email: &str,
        proxy: Option<&Socks5Proxy>,
    ) -> Result<Option<Discovery>, EngineError> {
        let io = NetworkIo::new(self.shared().http(proxy)?, proxy.is_some());
        let Some(servers) = discover(&io, email).await else {
            // 查找过程会忽略各个来源的错误。代理拒绝登录时必须说明，否则用户会以为邮箱不受支持。
            if let Some(proxy) = proxy {
                self.check_proxy_login(proxy, email).await?;
            }
            return Ok(None);
        };
        let provider = self.provider_for(&servers.imap.host);
        Ok(Some(Discovery {
            oauth: provider.map(|p| OauthOption {
                id: p.id.clone(),
                name: p.name.clone(),
            }),
            password: provider.is_none_or(|p| p.app_password),
            servers,
        }))
    }

    /// 代理先检查登录，再连接目标，因此目标能否连通并不重要。
    async fn check_proxy_login(&self, proxy: &Socks5Proxy, email: &str) -> Result<(), EngineError> {
        let Some((_, domain)) = split_address(email) else {
            return Ok(());
        };
        let target = Endpoint {
            host: domain,
            port: 443,
            security: Security::Plain,
        };
        let dialer = Dialer::new(self.shared().tls.clone(), Some(proxy.clone()))
            .with_connect_timeout(Duration::from_secs(10));
        match dialer.connect(&target).await {
            Err(err @ DialError::ProxyAuth(_)) => Err(ImapError::Dial(err).into()),
            _ => Ok(()),
        }
    }

    /// 该服务器可用的网页登录方式。
    pub fn oauth_option(&self, imap_host: &str) -> Option<OauthOption> {
        self.provider_for(imap_host).map(|p| OauthOption {
            id: p.id.clone(),
            name: p.name.clone(),
        })
    }

    fn provider_for(&self, host: &str) -> Option<&Provider> {
        self.shared()
            .providers
            .by_host(host)
            .filter(|p| p.client(Platform::current()).is_some())
    }

    /// 用密码添加账号。只有登录成功才会保存。
    pub async fn add_with_password(
        &self,
        email: &str,
        settings: AccountSettings,
        password: Zeroizing<String>,
    ) -> Result<Account, EngineError> {
        let email = normalize(email)?;
        let vault = self.shared().vault()?;
        self.ensure_new(&email).await?;
        let settings = AccountSettings {
            auth: AuthKind::Password,
            ..settings
        };
        check_proxy(&settings)?;
        self.verify(&settings, Credentials::Password(password.clone()))
            .await?;
        let id = self
            .shared()
            .db
            .write(move |txn| {
                let id = accounts::insert(txn, &email, &settings)?;
                credentials::put(txn, &vault, id, CredentialField::Password, &password, None)?;
                put_proxy_password(txn, Some(&vault), id, &settings)?;
                Ok(id)
            })
            .await?;
        self.added(id).await
    }

    /// 用浏览器授权添加账号。`open` 负责打开系统浏览器。
    pub async fn add_with_oauth(
        &self,
        email: &str,
        settings: AccountSettings,
        open: impl FnOnce(&Url) + Send,
    ) -> Result<Account, EngineError> {
        let email = normalize(email)?;
        let vault = self.shared().vault()?;
        self.ensure_new(&email).await?;
        check_proxy(&settings)?;
        let tokens = self.authorize(&email, &settings, open).await?;
        let id = self
            .shared()
            .db
            .write(move |txn| {
                let id = accounts::insert(txn, &email, &settings)?;
                put_tokens(txn, &vault, id, &tokens)?;
                put_proxy_password(txn, Some(&vault), id, &settings)?;
                Ok(id)
            })
            .await?;
        self.added(id).await
    }

    /// 授权失效后重新登录，账号的设置和本地邮件保持不变。
    pub async fn reauthorize(
        &self,
        id: i64,
        open: impl FnOnce(&Url) + Send,
    ) -> Result<(), EngineError> {
        let mut account = self.account(id).await?;
        let vault = self.shared().vault()?;
        self.shared()
            .unseal_proxy(id, &mut account.settings)
            .await?;
        let tokens = self
            .authorize(&account.email, &account.settings, open)
            .await?;
        self.replace_credentials(id, move |conn| put_tokens(conn, &vault, id, &tokens))
            .await
    }

    /// 更换密码。新密码能够登录才会保存。
    pub async fn change_password(
        &self,
        id: i64,
        password: Zeroizing<String>,
    ) -> Result<(), EngineError> {
        let mut account = self.account(id).await?;
        let vault = self.shared().vault()?;
        self.shared()
            .unseal_proxy(id, &mut account.settings)
            .await?;
        self.verify(&account.settings, Credentials::Password(password.clone()))
            .await?;
        self.replace_credentials(id, move |conn| {
            credentials::put(conn, &vault, id, CredentialField::Password, &password, None)
        })
        .await
    }

    /// 取消正在等待浏览器的授权。
    pub fn cancel_authorization(&self) {
        self.inner.authorization.send_modify(|id| *id += 1);
    }

    /// 保存设置。代理密码为空时保留原来的密码。
    pub async fn update_account(
        &self,
        id: i64,
        settings: AccountSettings,
    ) -> Result<(), EngineError> {
        let current = self.account(id).await?.settings;
        // 登录方式不能在这里改变，否则会留下不匹配的凭据。
        let settings = AccountSettings {
            auth: current.auth.clone(),
            ..settings
        };
        self.check_provider(&settings)?;
        // 只有新密码需要加密，其余修改不要求解锁。
        let new_password = settings
            .proxy
            .as_ref()
            .is_some_and(|p| p.password.is_some());
        let vault = new_password.then(|| self.shared().vault()).transpose()?;
        let moved = settings.user != current.user
            || !settings.imap.host.eq_ignore_ascii_case(&current.imap.host);
        self.stop_account(id).await?;
        let saved = self
            .shared()
            .db
            .write(move |txn| {
                accounts::update(txn, id, &settings)?;
                put_proxy_password(txn, vault.as_ref(), id, &settings)?;
                if moved {
                    // 换了邮箱，原来的邮件编号不再有意义。
                    folders::clear(txn, id)?;
                }
                Ok(())
            })
            .await;
        self.start_account(id).await?;
        self.shared().emit(Event::AccountsChanged);
        Ok(saved?)
    }

    pub async fn set_enabled(&self, id: i64, enabled: bool) -> Result<(), EngineError> {
        let mut settings = self.account(id).await?.settings;
        settings.enabled = enabled;
        self.update_account(id, settings).await
    }

    /// 删除账号以及本地保存的邮件和凭据，不影响服务器。
    pub async fn delete_account(&self, id: i64) -> Result<(), EngineError> {
        self.stop_account(id).await?;
        self.shared()
            .db
            .write(move |txn| accounts::delete(txn, id))
            .await?;
        self.shared().forget(id);
        self.shared().emit(Event::AccountsChanged);
        Ok(())
    }

    /// 检查发信服务器能否登录。
    pub async fn check_smtp(&self, id: i64) -> Result<(), EngineError> {
        let session = self.connector(id).await?.smtp().await?;
        session.quit().await;
        Ok(())
    }

    async fn added(&self, id: i64) -> Result<Account, EngineError> {
        self.start_account(id).await?;
        self.shared().emit(Event::AccountsChanged);
        self.account(id).await
    }

    async fn ensure_new(&self, email: &str) -> Result<(), EngineError> {
        let exists = self
            .accounts()
            .await?
            .iter()
            .any(|account| account.email.eq_ignore_ascii_case(email));
        if exists {
            return Err(ma_store::StoreError::DuplicateAccount.into());
        }
        Ok(())
    }

    /// 先停止账号任务再写入，避免进行中的刷新用旧令牌覆盖新令牌。
    async fn replace_credentials(
        &self,
        id: i64,
        write: impl FnOnce(&ma_store::rusqlite::Connection) -> Result<(), ma_store::StoreError>
        + Send
        + 'static,
    ) -> Result<(), EngineError> {
        // 旧令牌保存失败不重要，马上会被替换。
        let _ = self.stop_account(id).await;
        let saved = self.shared().db.write(move |txn| write(txn)).await;
        self.shared().forget(id);
        self.start_account(id).await?;
        Ok(saved?)
    }

    async fn authorize(
        &self,
        email: &str,
        settings: &AccountSettings,
        open: impl FnOnce(&Url) + Send,
    ) -> Result<TokenSet, EngineError> {
        let provider = self
            .check_provider(settings)?
            .ok_or(EngineError::UnknownProvider)?;
        let client = provider
            .client(Platform::current())
            .ok_or(EngineError::UnknownProvider)?;
        let http = self.shared().http(settings.proxy.as_ref())?;

        // 同时只保留一个授权流程，新的会取代旧的。
        self.cancel_authorization();
        let mut cancelled = self.inner.authorization.subscribe();
        let pending = AuthorizationFlow::start(provider, client, Some(email)).await?;
        let (redirect, verifier) = (pending.redirect_uri.clone(), pending.verifier.clone());
        open(&pending.url);
        let code = tokio::select! {
            code = pending.wait() => code?,
            _ = cancelled.changed() => return Err(EngineError::Cancelled),
        };
        let tokens = TokenClient::new(http)
            .exchange(provider, client, &code, &verifier, &redirect)
            .await?;
        let credentials = Credentials::Token(tokens.access_token.clone());
        match self.verify(settings, credentials).await {
            // 身份已经确认，只是邮箱没有开启 IMAP。保存账号，开启后会自动恢复。
            Ok(()) | Err(EngineError::Imap(ImapError::MailboxUnavailable(_))) => Ok(tokens),
            Err(err) => Err(err),
        }
    }

    /// 网页登录的令牌只能发给该服务商自己的服务器。
    pub(crate) fn check_provider(
        &self,
        settings: &AccountSettings,
    ) -> Result<Option<&Provider>, EngineError> {
        let AuthKind::Oauth { provider } = &settings.auth else {
            return Ok(None);
        };
        let provider = self.shared().provider(provider)?;
        let owns = |host: &str| {
            self.shared()
                .providers
                .by_host(host)
                .is_some_and(|found| found.id == provider.id)
        };
        if !owns(&settings.imap.host) || !owns(&settings.smtp.host) {
            return Err(EngineError::UnknownProvider);
        }
        Ok(Some(provider))
    }

    async fn verify(
        &self,
        settings: &AccountSettings,
        credentials: Credentials,
    ) -> Result<(), EngineError> {
        let shared = Arc::clone(self.shared());
        let session = open_imap(&shared, settings, credentials).await?;
        let _ = session.logout().await;
        Ok(())
    }
}

/// 新账号没有保存过代理密码，需要登录的代理必须同时提供。
fn check_proxy(settings: &AccountSettings) -> Result<(), EngineError> {
    match &settings.proxy {
        Some(proxy) if proxy.username.is_some() && proxy.password.is_none() => {
            Err(EngineError::ProxyPassword)
        }
        _ => Ok(()),
    }
}

/// 保存新的代理密码。代理不再需要登录时删除旧密码，没有提供新密码时不变。
fn put_proxy_password(
    conn: &Connection,
    vault: Option<&Vault>,
    id: i64,
    settings: &AccountSettings,
) -> Result<(), StoreError> {
    let field = CredentialField::ProxyPassword;
    match &settings.proxy {
        Some(proxy) if proxy.username.is_some() => match (&proxy.password, vault) {
            (Some(password), Some(vault)) => {
                credentials::put(conn, vault, id, field, password, None)
            }
            _ => Ok(()),
        },
        _ => credentials::delete(conn, id, field),
    }
}

fn normalize(email: &str) -> Result<String, EngineError> {
    let invalid = || ma_mail::compose::AddressError::Invalid(email.to_owned());
    let (local, domain) = split_address(email).ok_or_else(invalid)?;
    Ok(format!("{local}@{domain}"))
}
