//! 建立已登录的连接。

use std::sync::Arc;

use ma_mail::{
    imap::{Credentials, ImapConfig, ImapError, ImapSession},
    smtp::{SmtpConfig, SmtpError, SmtpSession},
};
use ma_net::Dialer;
use ma_store::{Account, AccountSettings, CredentialField, credentials};

use crate::{EngineError, shared::Shared};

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

    pub async fn imap(&self) -> Result<ImapSession, EngineError> {
        let credentials = self.credentials(None).await?;
        match open_imap(&self.shared, &self.account.settings, credentials.clone()).await {
            // 令牌可能在有效期内被服务商作废，强制刷新一次再判断。
            Err(ImapError::AuthRejected(_)) if matches!(credentials, Credentials::Token(_)) => {
                let credentials = self.credentials(Some(credentials)).await?;
                Ok(open_imap(&self.shared, &self.account.settings, credentials).await?)
            }
            other => Ok(other?),
        }
    }

    pub async fn smtp(&self) -> Result<SmtpSession, EngineError> {
        let credentials = self.credentials(None).await?;
        match open_smtp(&self.shared, &self.account.settings, credentials.clone()).await {
            Err(SmtpError::AuthRejected(_)) if matches!(credentials, Credentials::Token(_)) => {
                let credentials = self.credentials(Some(credentials)).await?;
                Ok(open_smtp(&self.shared, &self.account.settings, credentials).await?)
            }
            other => Ok(other?),
        }
    }

    async fn credentials(&self, rejected: Option<Credentials>) -> Result<Credentials, EngineError> {
        if let Some(broker) = self.shared.broker(&self.account)? {
            let rejected = match &rejected {
                Some(Credentials::Token(token)) => Some(token.as_str()),
                _ => None,
            };
            return Ok(Credentials::Token(broker.access_token(rejected).await?));
        }
        let (vault, id) = (self.shared.vault()?, self.account.id);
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
