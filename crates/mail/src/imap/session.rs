use std::{fmt, future::Future, time::Duration};

use io_imap::{
    client::{ImapClientAsync, ImapClientError},
    rfc2971::id::ImapServerIdOptions,
    rfc3501::{
        greeting::ImapGreetingOk, login::ImapLoginOptions, select::ImapMailboxSelectOptions,
    },
    rfc7628::auth_oauthbearer::ImapAuthOauthbearerOptions,
    sasl::{auth_plain::ImapAuthPlainOptions, auth_xoauth2::ImapAuthXoauth2Options},
    types::{
        command::SelectParameter,
        core::{IString, NString},
        mailbox::{ListMailbox, Mailbox},
        response::Capability,
    },
};
use ma_net::{Dialer, Endpoint, Security};
use zeroize::Zeroizing;

use crate::quirks;

use super::{
    FolderList, FolderRole, IdleOutcome, IdleStop, ImapError, driver::Connection,
    folder::parse_listing,
};

const STALL_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub enum Credentials {
    Password(Zeroizing<String>),
    /// OAuth 访问令牌。
    Token(Zeroizing<String>),
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Password(_) => "Password(***)",
            Self::Token(_) => "Token(***)",
        })
    }
}

#[derive(Clone, Debug)]
pub struct ImapConfig {
    pub endpoint: Endpoint,
    pub user: String,
    pub credentials: Credentials,
    pub stall_timeout: Duration,
}

impl ImapConfig {
    pub fn new(endpoint: Endpoint, user: impl Into<String>, credentials: Credentials) -> Self {
        Self {
            endpoint,
            user: user.into(),
            credentials,
            stall_timeout: STALL_TIMEOUT,
        }
    }

    fn requires_id(&self) -> bool {
        quirks::requires_client_id(&self.endpoint.host)
    }
}

/// 打开文件夹后的状态，是同步游标的来源。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Selected {
    pub exists: u32,
    pub uid_validity: Option<u32>,
    pub uid_next: Option<u32>,
    pub highest_modseq: Option<u64>,
}

/// 一条已登录的 IMAP 连接。
pub struct ImapSession {
    connection: Connection,
    capabilities: Vec<Capability<'static>>,
    /// 命令执行期间为 `true`。任务被取消或响应不完整时保持为 `true`，
    /// 防止后续命令读到上一条命令残留的响应。
    broken: bool,
}

impl ImapSession {
    pub async fn connect(dialer: &Dialer, config: &ImapConfig) -> Result<Self, ImapError> {
        let endpoint = &config.endpoint;
        let stream = dialer.connect(endpoint).await?;
        let mut connection = Connection::new(stream, config.stall_timeout);

        let greeting = if endpoint.security == Security::StartTls {
            connection = start_tls(dialer, config, connection).await?;
            // 加密前看到的能力列表不可信，升级后重新查询。
            ImapGreetingOk {
                capability: connection
                    .capability()
                    .await
                    .map_err(ImapError::from_command)?,
                pre_authenticated: false,
            }
        } else {
            connection
                .greeting()
                .await
                .map_err(ImapError::from_command)?
        };

        let mut session = Self {
            connection,
            capabilities: greeting.capability,
            broken: false,
        };
        // 登录前后各发一次，并且都在打开文件夹之前。
        if config.requires_id() {
            session.send_id().await?;
        }
        if !greeting.pre_authenticated {
            session.authenticate(config).await?;
        }
        if config.requires_id() {
            session.send_id().await?;
        }
        Ok(session)
    }

    pub fn is_usable(&self) -> bool {
        !self.broken
    }

    pub fn supports_idle(&self) -> bool {
        self.capabilities.contains(&Capability::Idle)
    }

    pub fn supports_condstore(&self) -> bool {
        self.capabilities.contains(&Capability::CondStore)
            || self.capabilities.contains(&Capability::QResync)
    }

    pub async fn folders(&mut self) -> Result<FolderList, ImapError> {
        let reference = Mailbox::try_from(String::new()).map_err(|_| ImapError::InvalidMailbox)?;
        let pattern = ListMailbox::try_from("*").map_err(|_| ImapError::InvalidMailbox)?;
        let output = self
            .command(async |c| c.list(reference, pattern).await)
            .await?;
        let folders = parse_listing(output.data);
        // 每个邮箱都有收件箱，没有就说明结果不可信。
        let has_inbox = folders.iter().any(|f| f.role == Some(FolderRole::Inbox));
        Ok(FolderList {
            complete: output.skipped.is_empty() && has_inbox,
            folders,
        })
    }

    pub async fn select(&mut self, path: &str) -> Result<Selected, ImapError> {
        let mailbox = Mailbox::try_from(path.to_owned()).map_err(|_| ImapError::InvalidMailbox)?;
        // 有的服务器只有在客户端声明支持后才返回 HIGHESTMODSEQ。
        let mut options = ImapMailboxSelectOptions::default();
        if self.supports_condstore() {
            options.parameters.push(SelectParameter::CondStore);
        }
        let data = self
            .command(async |c| c.select(mailbox, options).await)
            .await?
            .data;
        Ok(Selected {
            // 缺少邮件数时不能当成 0，否则会被理解为文件夹已清空。
            exists: data.exists.ok_or(ImapError::Incomplete)?,
            uid_validity: data.uid_validity.map(Into::into),
            uid_next: data.uid_next.map(Into::into),
            highest_modseq: data.highest_mod_seq,
        })
    }

    /// 等待已打开的文件夹发生变化。
    pub async fn idle(&mut self, max: Duration, stop: &IdleStop) -> Result<IdleOutcome, ImapError> {
        self.guard()?;
        let result = self.connection.idle(max, stop).await;
        self.release(result)
    }

    pub async fn noop(&mut self) -> Result<(), ImapError> {
        self.command(async |c| c.noop().await).await.map(drop)
    }

    pub async fn logout(mut self) -> Result<(), ImapError> {
        self.command(async |c| c.logout().await).await
    }

    async fn send_id(&mut self) -> Result<(), ImapError> {
        if !self.capabilities.contains(&Capability::Id) {
            return Ok(());
        }
        // 网易会拒绝空字段，因此每一项都必须有值。
        let fields = [
            ("name", "MailAggregator"),
            ("version", env!("CARGO_PKG_VERSION")),
            ("vendor", "MailAggregator"),
        ];
        let parameters = fields
            .into_iter()
            .filter_map(|(key, value)| {
                let key = IString::try_from(key).ok()?;
                let value = IString::try_from(value).ok()?;
                Some((key, NString(Some(value))))
            })
            .collect();
        let options = ImapServerIdOptions {
            parameters: Some(parameters),
        };
        match self.command(async |c| c.id(options).await).await {
            // ID 只是说明信息，被拒绝时继续登录。
            Ok(_) | Err(ImapError::Rejected(_)) => Ok(()),
            Err(err) => Err(err),
        }
    }

    async fn authenticate(&mut self, config: &ImapConfig) -> Result<(), ImapError> {
        self.guard()?;
        let result = self.run_auth(config).await;
        self.capabilities = self.release(result)?;
        Ok(())
    }

    async fn run_auth(
        &mut self,
        config: &ImapConfig,
    ) -> Result<Vec<Capability<'static>>, ImapError> {
        let advertised: Vec<String> = self.capabilities.iter().map(|c| c.to_string()).collect();
        let has = |name: &str| advertised.iter().any(|c| c.eq_ignore_ascii_case(name));
        let initial_request = has("SASL-IR");
        let user = config.user.as_str();
        let c = &mut self.connection;

        let result = match &config.credentials {
            Credentials::Password(password) => {
                let plain = has("AUTH=PLAIN") && !config.requires_id();
                if plain {
                    let options = ImapAuthPlainOptions {
                        initial_request,
                        ensure_capabilities: true,
                        ..Default::default()
                    };
                    c.auth_plain(None, user, password, options).await
                } else if !has("LOGINDISABLED") {
                    let options = ImapLoginOptions {
                        ensure_capabilities: true,
                        ..Default::default()
                    };
                    c.login(user, password, options).await
                } else {
                    return Err(ImapError::NoAuthMechanism);
                }
            }
            Credentials::Token(token) => {
                if has("AUTH=XOAUTH2") {
                    let options = ImapAuthXoauth2Options {
                        initial_request,
                        ensure_capabilities: true,
                        ..Default::default()
                    };
                    c.auth_xoauth2(user, token, options).await
                } else if has("AUTH=OAUTHBEARER") {
                    let options = ImapAuthOauthbearerOptions {
                        initial_request,
                        ensure_capabilities: true,
                        ..Default::default()
                    };
                    let Endpoint { host, port, .. } = &config.endpoint;
                    c.auth_oauthbearer(user, host, *port, token, options).await
                } else {
                    return Err(ImapError::NoAuthMechanism);
                }
            }
        };
        result.map_err(ImapError::from_auth)
    }

    pub(super) fn has_capability(&self, capability: &Capability<'static>) -> bool {
        self.capabilities.contains(capability)
    }

    pub(super) async fn command<T>(
        &mut self,
        f: impl AsyncFnOnce(&mut Connection) -> Result<T, ImapClientError>,
    ) -> Result<T, ImapError> {
        self.guard()?;
        let result = f(&mut self.connection)
            .await
            .map_err(ImapError::from_command);
        self.release(result)
    }

    fn guard(&mut self) -> Result<(), ImapError> {
        if self.broken {
            return Err(ImapError::Disconnected(None));
        }
        self.broken = true;
        Ok(())
    }

    fn release<T>(&mut self, result: Result<T, ImapError>) -> Result<T, ImapError> {
        self.broken = result.as_ref().is_err_and(|err| !err.keeps_connection());
        result
    }
}

/// 协商加密并升级连接。底层协程会自己读取问候语，因此要在读取问候语之前调用。
async fn start_tls(
    dialer: &Dialer,
    config: &ImapConfig,
    mut connection: Connection,
) -> Result<Connection, ImapError> {
    let leftover = connection
        .starttls()
        .await
        .map_err(ImapError::from_command)?;
    // 加密前夹带的数据可能是中间人注入的。
    if !leftover.is_empty() {
        return Err(ImapError::Rejected("加密协商期间收到多余数据".into()));
    }
    let stream = dialer
        .upgrade(&config.endpoint.host, connection.stream)
        .await?;
    Ok(Connection::new(stream, config.stall_timeout))
}

// 确保会话的操作可以放进 tokio::spawn。
#[allow(dead_code)]
fn assert_send(session: &mut ImapSession, stop: &IdleStop) {
    fn check(_: impl Future + Send) {}
    check(session.idle(Duration::ZERO, stop));
    check(session.folders());
    check(session.select(""));
}
