//! 发信。只在服务器明确接收后才算成功。

use std::{io, time::Duration};

use ma_net::{DialError, Dialer, Endpoint, MailStream, Security};
use mail_send::{
    Credentials as SmtpCredentials, Error as SendError, SmtpClient, smtp::message::Parameters,
};
use thiserror::Error;
use tokio::time::timeout;

use crate::imap::Credentials;

const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
/// 估算发送时限时假定的最低网速，字节每秒。
const MIN_SPEED: u64 = 8 * 1024;
/// 不向服务器透露本机名称。
const LOCAL_NAME: &str = "[127.0.0.1]";

#[derive(Debug, Error)]
pub enum SmtpError {
    #[error(transparent)]
    Dial(#[from] DialError),
    #[error("与服务器的连接已断开")]
    Disconnected(#[source] Option<io::Error>),
    #[error("服务器响应超时")]
    Timeout,
    #[error("登录被拒绝：{0}")]
    AuthRejected(String),
    #[error("服务器不支持可用的登录方式")]
    NoAuthMechanism,
    #[error("服务器不支持加密连接")]
    NoStartTls,
    #[error("服务器拒绝了收件人：{}", .0.iter().map(|(address, reason)| format!("{address}（{reason}）")).collect::<Vec<_>>().join("，"))]
    RecipientsRejected(Vec<(String, String)>),
    #[error("服务器拒绝了邮件：{0}")]
    Rejected(String),
    #[error("邮件大小超过服务器限制（{limit} 字节）")]
    TooLarge { limit: usize },
    #[error("邮箱地址无效：{0}")]
    InvalidAddress(String),
    #[error("没有收件人")]
    NoRecipients,
    /// 正文已经发出，但没有收到确认。不能自动重发，否则对方可能收到两封。
    #[error("邮件可能已经发出，但没有收到服务器确认。请先查看“已发送”或向对方确认，再决定是否重发")]
    Unconfirmed,
}

#[derive(Clone, Debug)]
pub struct SmtpConfig {
    pub endpoint: Endpoint,
    pub user: String,
    pub credentials: Credentials,
    pub timeout: Duration,
}

impl SmtpConfig {
    pub fn new(endpoint: Endpoint, user: impl Into<String>, credentials: Credentials) -> Self {
        Self {
            endpoint,
            user: user.into(),
            credentials,
            timeout: COMMAND_TIMEOUT,
        }
    }
}

/// 已登录、可以发信的连接。
pub struct SmtpSession {
    client: SmtpClient<MailStream>,
    max_size: Option<usize>,
    supports_utf8: bool,
}

impl SmtpSession {
    pub async fn connect(dialer: &Dialer, config: &SmtpConfig) -> Result<Self, SmtpError> {
        let endpoint = &config.endpoint;
        let mut client = SmtpClient {
            stream: dialer.connect(endpoint).await?,
            timeout: config.timeout,
        };
        let greeting = timeout(config.timeout, client.read())
            .await
            .map_err(|_| SmtpError::Timeout)?
            .map_err(from_command)?;
        if !greeting.is_positive_completion() {
            return Err(SmtpError::Disconnected(Some(io::Error::other(
                greeting.message,
            ))));
        }
        let mut capabilities = client.ehlo(LOCAL_NAME).await.map_err(from_command)?;

        if endpoint.security == Security::StartTls {
            if !capabilities.has_capability(smtp_proto::EXT_START_TLS) {
                return Err(SmtpError::NoStartTls);
            }
            let reply = client.cmd(b"STARTTLS\r\n").await.map_err(from_command)?;
            if !reply.is_positive_completion() {
                return Err(SmtpError::NoStartTls);
            }
            client.stream = dialer.upgrade(&endpoint.host, client.stream).await?;
            // 加密前看到的能力列表不可信，重新查询。
            capabilities = client.ehlo(LOCAL_NAME).await.map_err(from_command)?;
        }

        let user = config.user.clone();
        let credentials = match &config.credentials {
            Credentials::Password(password) => SmtpCredentials::Plain {
                username: user,
                secret: password.to_string(),
            },
            Credentials::Token(token) => SmtpCredentials::XOauth2 {
                username: user,
                secret: token.to_string(),
            },
        };
        client
            .authenticate(&credentials, &capabilities)
            .await
            .map_err(from_auth)?;
        Ok(Self {
            client,
            max_size: Some(capabilities.size).filter(|size| *size > 0),
            supports_utf8: capabilities.has_capability(smtp_proto::EXT_SMTP_UTF8),
        })
    }

    /// 发送一封邮件。任何一个收件人被拒绝都会放弃整封邮件，
    /// 避免用户以为所有人都收到了。
    pub async fn send(
        &mut self,
        from: &str,
        recipients: &[String],
        message: &[u8],
    ) -> Result<(), SmtpError> {
        if recipients.is_empty() {
            return Err(SmtpError::NoRecipients);
        }
        for address in std::iter::once(from).chain(recipients.iter().map(String::as_str)) {
            self.check_address(address)?;
        }
        if let Some(limit) = self.max_size.filter(|limit| message.len() > *limit) {
            return Err(SmtpError::TooLarge { limit });
        }

        let mut parameters = Parameters::new();
        if !from.is_ascii() || recipients.iter().any(|address| !address.is_ascii()) {
            parameters.add("SMTPUTF8");
        }
        self.client
            .mail_from(from, &parameters)
            .await
            .map_err(from_command)?;

        let mut rejected = Vec::new();
        for address in recipients {
            match self.client.rcpt_to(address, &Parameters::new()).await {
                Ok(()) => {}
                Err(SendError::UnexpectedReply(reply)) => {
                    rejected.push((address.clone(), reply.message));
                }
                Err(err) => return Err(from_command(err)),
            }
        }
        if !rejected.is_empty() {
            let _ = self.client.rset().await;
            return Err(SmtpError::RecipientsRejected(rejected));
        }

        let reply = self.client.cmd(b"DATA\r\n").await.map_err(from_command)?;
        if reply.code != 354 {
            return Err(SmtpError::Rejected(reply.message));
        }
        // 从这里开始，中断意味着结果未知。
        let limit = self.client.timeout * 2 + Duration::from_secs(message.len() as u64 / MIN_SPEED);
        let reply = timeout(limit, async {
            self.client.write_message(message).await?;
            self.client.read().await
        })
        .await;
        match reply {
            Ok(Ok(reply)) if reply.is_positive_completion() => Ok(()),
            Ok(Ok(reply)) => Err(SmtpError::Rejected(reply.message)),
            Ok(Err(_)) | Err(_) => Err(SmtpError::Unconfirmed),
        }
    }

    pub async fn quit(self) {
        let _ = timeout(Duration::from_secs(5), self.client.quit()).await;
    }

    /// 地址会直接写进命令，必须排除能够注入额外命令的字符。
    fn check_address(&self, address: &str) -> Result<(), SmtpError> {
        let valid = address.rsplit_once('@').is_some_and(|(local, domain)| {
            !local.is_empty()
                && !domain.is_empty()
                && !address
                    .chars()
                    .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '<' | '>'))
        });
        if !valid || (!address.is_ascii() && !self.supports_utf8) {
            return Err(SmtpError::InvalidAddress(address.to_owned()));
        }
        Ok(())
    }
}

fn from_command(err: SendError) -> SmtpError {
    match err {
        SendError::Timeout => SmtpError::Timeout,
        SendError::Io(err) => SmtpError::Disconnected(Some(err)),
        SendError::UnexpectedReply(reply) => SmtpError::Rejected(reply.message),
        // 连接后没有任何回应就断开，多半是网络封锁了该端口。
        SendError::UnparseableReply => SmtpError::Disconnected(None),
        err => SmtpError::Disconnected(Some(io::Error::other(err.to_string()))),
    }
}

fn from_auth(err: SendError) -> SmtpError {
    match err {
        SendError::AuthenticationFailed(reply) | SendError::UnexpectedReply(reply) => {
            // 4xx 是服务器临时故障，不代表凭据错误。
            if reply.code / 100 == 4 {
                SmtpError::Disconnected(Some(io::Error::other(reply.message)))
            } else {
                SmtpError::AuthRejected(reply.message)
            }
        }
        SendError::UnsupportedAuthMechanism => SmtpError::NoAuthMechanism,
        err => from_command(err),
    }
}
