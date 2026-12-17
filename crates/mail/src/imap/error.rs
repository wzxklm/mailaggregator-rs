use std::io;

use io_imap::{
    client::ImapClientError,
    rfc3501::starttls::ImapStartTlsError,
    rfc7628::auth_oauthbearer::ImapAuthOauthbearerError,
    sasl::auth_xoauth2::ImapAuthXoauth2Error,
    send::ImapStatusError,
    types::response::{Code, StatusKind},
};
use ma_net::DialError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ImapError {
    #[error(transparent)]
    Dial(#[from] DialError),
    /// 连接中断，或处于无法继续使用的状态。重新连接即可。
    #[error("与服务器的连接已断开")]
    Disconnected(#[source] Option<io::Error>),
    #[error("服务器响应超时")]
    Timeout,
    /// 服务器明确拒绝了用户名、密码或令牌。
    #[error("登录被拒绝：{0}")]
    AuthRejected(String),
    #[error("服务器不支持可用的登录方式")]
    NoAuthMechanism,
    /// 服务器对命令回答 NO 或 BAD，连接仍可继续使用。
    #[error("服务器拒绝了请求：{0}")]
    Rejected(String),
    #[error("文件夹名称无效")]
    InvalidMailbox,
    /// 服务器的响应无法解析，连接不能再使用。
    #[error("无法解析服务器响应")]
    Protocol(#[source] Box<ImapClientError>),
}

impl ImapError {
    /// 重新连接后重试是否可能成功。
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::Dial(_) | Self::Disconnected(_) | Self::Timeout | Self::Protocol(_)
        )
    }

    /// 命令正常结束、只是被服务器拒绝，因此连接仍然同步。
    pub(super) fn keeps_connection(&self) -> bool {
        matches!(
            self,
            Self::Rejected(_) | Self::AuthRejected(_) | Self::InvalidMailbox
        )
    }

    pub(super) fn from_command(err: ImapClientError) -> Self {
        if let Some(status) = err.status() {
            return Self::Rejected(status.text.clone());
        }
        Self::from_transport(err)
    }

    /// 登录阶段的错误分类。只有明确的拒绝才算凭据错误，
    /// 服务器繁忙等临时故障不能让用户重新登录。
    pub(super) fn from_auth(err: ImapClientError) -> Self {
        if let Some(status) = err.status() {
            return if is_temporary(status) {
                Self::Disconnected(Some(io::Error::other(status.text.clone())))
            } else {
                Self::AuthRejected(status.text.clone())
            };
        }
        match &err {
            ImapClientError::AuthXOAuth2(ImapAuthXoauth2Error::NoWithError { info, .. })
            | ImapClientError::AuthOAuthBearer(ImapAuthOauthbearerError::NoWithError {
                info,
                ..
            }) => Self::AuthRejected(info.clone()),
            _ => Self::from_transport(err),
        }
    }

    fn from_transport(err: ImapClientError) -> Self {
        match err {
            ImapClientError::Io(err) if err.kind() == io::ErrorKind::TimedOut => Self::Timeout,
            ImapClientError::Io(err) => Self::Disconnected(Some(err)),
            ImapClientError::StartTls(ImapStartTlsError::No(_) | ImapStartTlsError::Bad(_)) => {
                Self::Rejected("服务器不支持加密连接".into())
            }
            err if err.is_connection_lost() => {
                Self::Disconnected(Some(io::Error::other(err.to_string())))
            }
            err => Self::Protocol(Box::new(err)),
        }
    }
}

fn is_temporary(status: &ImapStatusError) -> bool {
    if status.kind != StatusKind::No {
        return false;
    }
    let Some(Code::Other(code)) = &status.code else {
        return false;
    };
    // RFC 5530：服务器暂时不可用、资源占用或达到限制。
    let code = String::from_utf8_lossy(code.inner()).to_ascii_uppercase();
    ["UNAVAILABLE", "INUSE", "LIMIT", "SERVERBUG"]
        .iter()
        .any(|name| code.starts_with(name))
}
