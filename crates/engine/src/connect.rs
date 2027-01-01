//! 建立已登录的连接。

use std::sync::Arc;

use ma_auth::TokenError;
use ma_mail::{
    imap::{Credentials, ImapConfig, ImapError, ImapSession},
    smtp::{SmtpConfig, SmtpError, SmtpSession},
};
use ma_net::{DialError, Dialer};
use ma_store::{Account, AccountSettings, CredentialField, credentials};

use crate::{BrokerError, EngineError, shared::Shared};

/// 一个账号的连接参数。可以复制给多个任务使用。
#[derive(Clone)]
pub(crate) struct Connector {
    shared: Arc<Shared>,
    account: Account,
}

impl Connector {
    pub fn new(shared: Arc<Shared>, account: Account) -> Self {
        Self { shared, account }
    }

    /// 带有代理密码的账号。每次连接时读取，解锁或重新填写后立即生效。
    async fn account(&self) -> Result<Account, EngineError> {
        let mut account = self.account.clone();
        self.shared
            .unseal_proxy(account.id, &mut account.settings)
            .await?;
        Ok(account)
    }

    pub async fn imap(&self) -> Result<ImapSession, EngineError> {
        let account = self.account().await?;
        let credentials = self.credentials(&account, None).await?;
        match open_imap(&self.shared, &account.settings, credentials.clone()).await {
            // 令牌可能在有效期内被服务商作废，强制刷新一次再判断。
            Err(ImapError::AuthRejected(_)) if matches!(credentials, Credentials::Token(_)) => {
                let credentials = self.credentials(&account, Some(credentials)).await?;
                Ok(open_imap(&self.shared, &account.settings, credentials).await?)
            }
            other => Ok(other?),
        }
    }

    pub async fn smtp(&self) -> Result<SmtpSession, EngineError> {
        let account = self.account().await?;
        let credentials = self.credentials(&account, None).await?;
        match open_smtp(&self.shared, &account.settings, credentials.clone()).await {
            Err(SmtpError::AuthRejected(_)) if matches!(credentials, Credentials::Token(_)) => {
                let credentials = self.credentials(&account, Some(credentials)).await?;
                Ok(open_smtp(&self.shared, &account.settings, credentials).await?)
            }
            other => Ok(other?),
        }
    }

    async fn credentials(
        &self,
        account: &Account,
        rejected: Option<Credentials>,
    ) -> Result<Credentials, EngineError> {
        if let Some(broker) = self.shared.broker(account).await? {
            let rejected = match &rejected {
                Some(Credentials::Token(token)) => Some(token.as_str()),
                _ => None,
            };
            let token = match broker.access_token(rejected).await {
                Err(err @ BrokerError::Token(TokenError::Transient(_))) => {
                    // 代理密码可能在此期间失效，HTTP 客户端说不清原因。
                    if let Some(proxy) = &account.settings.proxy
                        && let Err(refused @ DialError::ProxyAuth(_)) = proxy.negotiate().await
                    {
                        return Err(EngineError::Proxy(refused));
                    }
                    return Err(err.into());
                }
                other => other?,
            };
            return Ok(Credentials::Token(token));
        }
        let (vault, id) = (self.shared.vault()?, account.id);
        let stored = self
            .shared
            .db
            .read(move |conn| credentials::get(conn, &vault, id, CredentialField::Password))
            .await?;
        stored
            .map(|credential| Credentials::Password(credential.value))
            .ok_or(EngineError::NoCredentials)
    }
}

pub(crate) async fn open_imap(
    shared: &Shared,
    settings: &AccountSettings,
    credentials: Credentials,
) -> Result<ImapSession, ImapError> {
    let dialer = Dialer::new(shared.tls.clone(), settings.proxy.clone());
    let config = ImapConfig::new(settings.imap.clone(), &settings.user, credentials);
    ImapSession::connect(&dialer, &config).await
}

async fn open_smtp(
    shared: &Shared,
    settings: &AccountSettings,
    credentials: Credentials,
) -> Result<SmtpSession, SmtpError> {
    let dialer = Dialer::new(shared.tls.clone(), settings.proxy.clone());
    let config = SmtpConfig::new(settings.smtp.clone(), &settings.user, credentials);
    SmtpSession::connect(&dialer, &config).await
}
