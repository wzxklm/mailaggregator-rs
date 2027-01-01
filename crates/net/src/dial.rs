use std::{fmt, io, sync::Arc, time::Duration};

use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use rustls::{ClientConfig, pki_types::ServerName};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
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

    /// 只与代理完成登录，不连接任何目标。返回 HTTP 客户端应当使用的设置。
    ///
    /// reqwest 有密码时只提供密码认证，遇到不要求登录的代理会失败，而且不说明代理
    /// 是否拒绝了登录。先在这里协商，它的行为就与 [`Dialer`] 一致。
    pub async fn negotiate(&self) -> Result<Self, DialError> {
        timeout(Duration::from_secs(15), self.handshake())
            .await
            .map_err(|_| DialError::Timeout {
                host: self.host.clone(),
                port: self.port,
            })?
            .map_err(proxy_error)
    }

    async fn handshake(&self) -> Result<Self, tokio_socks::Error> {
        use tokio_socks::Error::{
            InvalidAuthValues, InvalidResponseVersion, NoAcceptableAuthMethods,
            PasswordAuthFailure, UnknownAuthMethod,
        };
        let mut stream = TcpStream::connect((self.host.as_str(), self.port)).await?;
        let login = self.login();
        let offer: &[u8] = if login.is_some() {
            &[5, 2, 0, 2]
        } else {
            &[5, 1, 0]
        };
        stream.write_all(offer).await?;
        let mut reply = [0; 2];
        stream.read_exact(&mut reply).await?;
        match (reply, login) {
            ([5, 0], _) => Ok(Self {
                username: None,
                password: None,
                ..self.clone()
            }),
            ([5, 2], Some((username, password))) => {
                let mut request = Zeroizing::new(vec![1]);
                for field in [username, password] {
                    let len = u8::try_from(field.len()).ok().filter(|len| *len > 0);
                    request.push(len.ok_or(InvalidAuthValues("length must be 1 to 255"))?);
                    request.extend_from_slice(field.as_bytes());
                }
                stream.write_all(&request).await?;
                stream.read_exact(&mut reply).await?;
                match reply[1] {
                    0 => Ok(self.clone()),
                    code => Err(PasswordAuthFailure(code)),
                }
            }
            ([5, 0xff], _) => Err(NoAcceptableAuthMethods),
            ([5, _], _) => Err(UnknownAuthMethod),
            _ => Err(InvalidResponseVersion),
        }
    }

    /// 用于 HTTP 客户端。域名交给代理解析（socks5h）。须先调用 [`Self::negotiate`]。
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
