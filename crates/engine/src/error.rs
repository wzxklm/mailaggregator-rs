use std::{error::Error, sync::Arc};

use ma_auth::{FlowError, ProvidersError, TokenError};
use ma_mail::{compose::AddressError, imap::ImapError, smtp::SmtpError};
use ma_net::DialError;
use ma_store::{StoreError, VaultError};
use serde::{Serialize, Serializer, ser::SerializeStruct};
use thiserror::Error;

use crate::BrokerError;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("无法创建数据目录")]
    DataDir(#[source] std::io::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error("保险箱尚未解锁")]
    Locked,
    #[error("后台任务异常终止")]
    Interrupted,
    #[error("无法初始化加密连接")]
    Tls(#[from] rustls::Error),
    #[error("无法初始化网络")]
    Http(#[source] reqwest::Error),
    #[error(transparent)]
    Imap(#[from] ImapError),
    #[error(transparent)]
    Smtp(#[from] SmtpError),
    #[error(transparent)]
    Broker(#[from] BrokerError),
    #[error(transparent)]
    Providers(#[from] ProvidersError),
    #[error(transparent)]
    Flow(#[from] FlowError),
    #[error(transparent)]
    Token(#[from] TokenError),
    #[error("已取消")]
    Cancelled,
    #[error("没有保存该账号的登录信息，需要重新登录")]
    NoCredentials,
    #[error(transparent)]
    Proxy(DialError),
    #[error("没有保存代理的密码")]
    ProxyPassword,
    #[error("该服务器不支持所选的网页登录方式")]
    UnknownProvider,
    #[error(transparent)]
    Address(#[from] AddressError),
    #[error("没有填写收件人")]
    NoRecipients,
    /// 服务器重新编号后，本地编号可能指向另一封邮件，必须先同步。
    #[error("文件夹内容已变化，请刷新后重试")]
    Stale,
    #[error("没有找到“已删除”文件夹，只能永久删除")]
    NoTrash,
    #[error("不能在不同账号之间移动邮件")]
    CrossAccount,
    #[error("尚未配置 AI 服务")]
    AiNotConfigured,
    #[error("AI 服务地址无效")]
    AiAddress,
    #[error("AI 服务返回错误（{status}）：{message}")]
    AiStatus { status: u16, message: String },
    #[error("无法连接 AI 服务")]
    AiNetwork(#[source] reqwest::Error),
    #[error("AI 服务的响应无法识别")]
    AiResponse,
    #[error("无法识别的验证码配置：{0}")]
    InvalidTotp(&'static str),
    #[error("导出密码不正确，或文件已损坏")]
    ExportPassword,
    #[error("导出密码太短")]
    ExportPasswordShort,
    #[error("不是 MailAggregator 的导出文件，或由更新的版本创建")]
    ExportFormat,
    #[error("无法连接更新服务器")]
    UpdateNetwork(#[source] reqwest::Error),
    #[error("更新服务器返回错误（{0}）")]
    UpdateStatus(u16),
    #[error("更新信息无法识别：{0}")]
    UpdateResponse(String),
    #[error("安装包不完整或签名不符：{0}")]
    UpdatePackage(String),
    #[error("无法安装更新：{0}")]
    UpdateInstall(String),
    #[error("系统尚未允许本应用安装更新")]
    UpdatePermission,
    #[error("应用所在的位置无法更新：{0}")]
    UpdateLocation(String),
    #[error("无法加载图片")]
    Image,
    #[error("无法读取文件 {0}")]
    File(String, #[source] std::io::Error),
    #[error(transparent)]
    Shared(Arc<EngineError>),
}

impl EngineError {
    /// 稳定的错误代号，界面据此显示对应语言的说明。
    pub fn code(&self) -> &'static str {
        match self {
            Self::DataDir(_) => "data_dir",
            Self::Store(StoreError::DuplicateAccount) => "duplicate_account",
            Self::Store(StoreError::NotFound) => "not_found",
            Self::Store(_) => "database",
            Self::Vault(VaultError::WrongPassphrase) => "wrong_passphrase",
            Self::Vault(_) | Self::Locked => "vault",
            Self::Interrupted => "interrupted",
            Self::Tls(_) | Self::Http(_) => "network",
            Self::Proxy(DialError::ProxyAuth(_))
            | Self::Imap(ImapError::Dial(DialError::ProxyAuth(_)))
            | Self::Smtp(SmtpError::Dial(DialError::ProxyAuth(_))) => "proxy_auth",
            Self::Proxy(_) => "network",
            Self::Imap(err) => match err {
                ImapError::Dial(_) | ImapError::Disconnected(_) | ImapError::Timeout => "network",
                ImapError::AuthRejected(_) => "login_rejected",
                ImapError::MailboxUnavailable(_) => "mailbox_unavailable",
                ImapError::NoAuthMechanism => "no_auth_mechanism",
                ImapError::Rejected(_) => "server_rejected",
                ImapError::NotFound => "message_gone",
                _ => "protocol",
            },
            Self::Smtp(err) => match err {
                SmtpError::Dial(_) | SmtpError::Disconnected(_) | SmtpError::Timeout => {
                    "smtp_network"
                }
                SmtpError::AuthRejected(_) => "smtp_login_rejected",
                SmtpError::NoAuthMechanism | SmtpError::NoStartTls => "no_auth_mechanism",
                SmtpError::RecipientsRejected(_) => "recipients_rejected",
                SmtpError::Rejected(_) => "message_rejected",
                SmtpError::TooLarge { .. } => "message_too_large",
                SmtpError::InvalidAddress(_) => "invalid_address",
                SmtpError::NoRecipients => "no_recipients",
                SmtpError::Unconfirmed => "send_unconfirmed",
            },
            Self::Broker(BrokerError::Token(err)) | Self::Token(err) => match err {
                TokenError::ReauthRequired(_) => "login_expired",
                TokenError::Transient(_) => "network",
                _ => "token",
            },
            Self::Broker(BrokerError::Store(StoreError::Vault(_))) => "vault",
            Self::Broker(_) => "database",
            Self::Providers(_) | Self::UnknownProvider => "unknown_provider",
            Self::Flow(FlowError::Timeout) => "oauth_timeout",
            Self::Flow(FlowError::Denied(_)) => "oauth_denied",
            Self::Flow(_) => "oauth",
            Self::Cancelled => "cancelled",
            Self::NoCredentials => "login_expired",
            Self::ProxyPassword => "proxy_password",
            Self::Address(_) => "invalid_address",
            Self::NoRecipients => "no_recipients",
            Self::Stale => "stale",
            Self::NoTrash => "no_trash",
            Self::CrossAccount => "cross_account",
            Self::AiNotConfigured => "ai_not_configured",
            Self::AiAddress => "ai_address",
            Self::AiStatus { .. } => "ai_status",
            Self::AiNetwork(_) => "ai_network",
            Self::AiResponse => "ai_response",
            Self::InvalidTotp(_) => "invalid_totp",
            Self::ExportPassword => "export_password",
            Self::ExportPasswordShort => "export_password_short",
            Self::ExportFormat => "export_format",
            Self::UpdateNetwork(_) => "update_network",
            Self::UpdateStatus(_) => "update_status",
            Self::UpdateResponse(_) => "update_response",
            Self::UpdatePackage(_) => "update_package",
            Self::UpdateInstall(_) => "update_install",
            Self::UpdatePermission => "update_permission",
            Self::UpdateLocation(_) => "update_location",
            Self::Image => "image",
            Self::File(..) => "file",
            Self::Shared(err) => err.code(),
        }
    }

    /// 只有用户重新登录才能恢复。
    pub fn requires_login(&self) -> bool {
        match self {
            Self::NoCredentials | Self::ProxyPassword => true,
            // 换了密钥库后，原先保存的凭据无法解密。
            Self::Store(StoreError::Vault(VaultError::Decrypt)) => true,
            Self::Broker(BrokerError::Store(StoreError::Vault(VaultError::Decrypt))) => true,
            Self::Broker(err) => err.requires_login(),
            Self::Token(TokenError::ReauthRequired(_)) => true,
            Self::Shared(err) => err.requires_login(),
            _ => false,
        }
    }

    /// 包含底层原因的完整说明，用于显示。
    pub fn describe(&self) -> String {
        let mut text = self.to_string();
        let mut source = self.source();
        while let Some(err) = source {
            let part = err.to_string();
            if !part.is_empty() && !text.contains(&part) {
                text.push('：');
                text.push_str(&part);
            }
            source = err.source();
        }
        text
    }

    /// 可以写进日志的说明。服务器返回的文字可能含有邮箱地址等内容，只记代号。
    pub(crate) fn log_text(&self) -> String {
        match self {
            Self::Imap(ImapError::Dial(_))
            | Self::Smtp(SmtpError::Dial(_))
            | Self::Proxy(_)
            | Self::Store(_)
            | Self::Vault(_) => format!("{}: {}", self.code(), self.describe()),
            Self::Shared(err) => err.log_text(),
            _ => self.code().to_owned(),
        }
    }
}

/// 传给界面的形式：代号用于翻译，`message` 为详细说明。
impl Serialize for EngineError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut out = serializer.serialize_struct("EngineError", 2)?;
        out.serialize_field("code", self.code())?;
        out.serialize_field("message", &self.describe())?;
        out.end()
    }
}
