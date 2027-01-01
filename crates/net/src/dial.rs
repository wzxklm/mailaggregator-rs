use std::{fmt, io, sync::Arc, time::Duration};

use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use rustls::{ClientConfig, pki_types::ServerName};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::{net::TcpStream, time::timeout};
use tokio_rustls::TlsConnector;
use tokio_socks::tcp::Socks5Stream;
use zeroize::Zeroizing;

use crate::MailStream;

#[derive(Debug, Error)]
pub enum DialError {
    #[error("连接 {host}:{port} 超时")]
    Timeout { host: String, port: u16 },
    #[error("无法连接 {host}:{port}")]
    Connect {
        host: String,
        port: u16,
        #[source]
        source: io::Error,
    },
    #[error("SOCKS5 代理连接失败")]
    Proxy(#[source] tokio_socks::Error),
    /// 用户名或密码不正确，或者代理要求认证而没有填写。
    #[error("SOCKS5 代理拒绝了登录")]
    ProxyAuth(#[source] tokio_socks::Error),
    #[error("与 {host} 的 TLS 握手失败")]
    Tls {
        host: String,
        #[source]
        source: io::Error,
    },
    #[error("无效的服务器名称：{0}")]
    InvalidHost(String),
    #[error("连接已经加密，不能再次升级")]
    AlreadyTls,
}

/// 连接的加密方式。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    /// 连接即加密（993 / 465）。
    Tls,
    /// 先明文后升级。服务器不支持升级时必须失败，不能退回明文。
    StartTls,
    /// 全程明文，只有用户明确允许时才可使用。
    Plain,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub security: Security,
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct Socks5Proxy {
    pub host: String,
    pub port: u16,
    /// 为空表示代理不需要登录。
    #[serde(default)]
    pub username: Option<String>,
    /// 只进不出：界面可以提交新密码，但读不到已保存的密码。
    #[serde(default, skip_serializing)]
    pub password: Option<Zeroizing<String>>,
}

impl Socks5Proxy {
    /// 需要登录时返回用户名和密码。
    fn login(&self) -> Option<(&str, &str)> {
        let username = self.username.as_deref()?;
        Some((username, self.password.as_ref().map_or("", |p| p.as_str())))
    }

    /// 用于 HTTP 客户端。域名交给代理解析（socks5h）。
    pub fn for_http(&self) -> Result<reqwest::Proxy, reqwest::Error> {
        // IPv6 地址在网址中需要方括号。
        let host = match self.host.parse::<std::net::Ipv6Addr>() {
            Ok(ip) => format!("[{ip}]"),
            Err(_) => self.host.clone(),
        };
        let proxy = reqwest::Proxy::all(format!("socks5h://{host}:{}", self.port))?;
        // reqwest 会按网址的规则解码一次，不先编码的话，含有 `%20` 之类字符的密码会被改变。
        let encode = |text| utf8_percent_encode(text, NON_ALPHANUMERIC).to_string();
        Ok(match self.login() {
            Some((username, password)) => proxy.basic_auth(&encode(username), &encode(password)),
            None => proxy,
        })
    }
}

impl fmt::Debug for Socks5Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Socks5Proxy")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("login", &self.username.is_some())
            .finish()
    }
}

/// 每个账号一个拨号器，携带该账号的代理设置。
#[derive(Clone)]
pub struct Dialer {
    tls: Arc<ClientConfig>,
    proxy: Option<Socks5Proxy>,
    connect_timeout: Duration,
}

impl Dialer {
    pub fn new(tls: Arc<ClientConfig>, proxy: Option<Socks5Proxy>) -> Self {
        Self {
            tls,
            proxy,
            connect_timeout: Duration::from_secs(20),
        }
    }

    pub fn with_connect_timeout(mut self, value: Duration) -> Self {
        self.connect_timeout = value;
        self
    }

    /// 打开到端点的连接。`StartTls` 返回尚未加密的连接，
    /// 协议层完成协商后再调用 [`Dialer::upgrade`]。
    pub async fn connect(&self, endpoint: &Endpoint) -> Result<MailStream, DialError> {
        let host = endpoint.host.as_str();
        let port = endpoint.port;
        let fut = async {
            let tcp = self.tcp(host, port).await?;
            match endpoint.security {
                Security::Tls => self.handshake(host, tcp).await,
                Security::StartTls | Security::Plain => Ok(MailStream::Plain(tcp)),
            }
        };
        timeout(self.connect_timeout, fut)
            .await
            .map_err(|_| DialError::Timeout {
                host: host.to_owned(),
                port,
            })?
    }

    /// 把 STARTTLS 协商完成的明文连接升级为 TLS。
    pub async fn upgrade(&self, host: &str, stream: MailStream) -> Result<MailStream, DialError> {
        let MailStream::Plain(tcp) = stream else {
            return Err(DialError::AlreadyTls);
        };
        timeout(self.connect_timeout, self.handshake(host, tcp))
            .await
            .map_err(|_| DialError::Timeout {
                host: host.to_owned(),
                port: 0,
            })?
    }

    async fn tcp(&self, host: &str, port: u16) -> Result<TcpStream, DialError> {
        let stream = match &self.proxy {
            // 把域名交给代理解析，避免在本机泄露 DNS 查询。
            Some(proxy) => {
                let address = (proxy.host.as_str(), proxy.port);
                let target = (host, port);
                match proxy.login() {
                    Some((username, password)) => {
                        Socks5Stream::connect_with_password(address, target, username, password)
                            .await
                    }
                    None => Socks5Stream::connect(address, target).await,
                }
                .map_err(proxy_error)?
                .into_inner()
            }
            None => {
                TcpStream::connect((host, port))
                    .await
                    .map_err(|source| DialError::Connect {
                        host: host.to_owned(),
                        port,
                        source,
                    })?
            }
        };
        let _ = stream.set_nodelay(true);
        Ok(stream)
    }

    async fn handshake(&self, host: &str, tcp: TcpStream) -> Result<MailStream, DialError> {
        let name = ServerName::try_from(host.to_owned())
            .map_err(|_| DialError::InvalidHost(host.to_owned()))?;
        let tls = TlsConnector::from(self.tls.clone())
            .connect(name, tcp)
            .await
            .map_err(|source| DialError::Tls {
                host: host.to_owned(),
                source,
            })?;
        Ok(MailStream::Tls(Box::new(tls)))
    }
}

fn proxy_error(err: tokio_socks::Error) -> DialError {
    use tokio_socks::Error::{
        AuthorizationRequired, InvalidAuthValues, NoAcceptableAuthMethods, PasswordAuthFailure,
    };
    match err {
        AuthorizationRequired
        | InvalidAuthValues(_)
        | NoAcceptableAuthMethods
        | PasswordAuthFailure(_) => DialError::ProxyAuth(err),
        err => DialError::Proxy(err),
    }
}
