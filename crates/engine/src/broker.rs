use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ma_auth::{ClientConfig, Provider, TokenClient, TokenError, TokenSet};
use ma_store::{CredentialField, Db, StoreError, Vault, credentials, rusqlite::Connection};
use thiserror::Error;
use tokio::sync::Mutex;
use zeroize::Zeroizing;

#[derive(Debug, Error)]
pub enum BrokerError {
    #[error(transparent)]
    Token(#[from] TokenError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("刷新任务异常终止")]
    Interrupted,
}

impl BrokerError {
    pub fn requires_login(&self) -> bool {
        matches!(self, Self::Token(TokenError::ReauthRequired(_)))
    }
}

/// 管理一个账号的 OAuth 令牌。
///
/// 同一时间只有一次刷新：部分服务商每次刷新都会作废旧的 refresh token，
/// 重复使用旧值会导致整个授权被吊销。
#[derive(Clone)]
pub struct TokenBroker {
    inner: Arc<Inner>,
}

struct Inner {
    account: i64,
    db: Db,
    vault: Vault,
    client: TokenClient,
    provider: Provider,
    config: ClientConfig,
    /// 已取得但尚未成功落盘的令牌。写入失败时保留，下次先重试写入。
    unsaved: Mutex<Option<TokenSet>>,
}

impl TokenBroker {
    pub fn new(
        account: i64,
        db: Db,
        vault: Vault,
        client: TokenClient,
        provider: Provider,
        config: ClientConfig,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                account,
                db,
                vault,
                client,
                provider,
                config,
                unsaved: Mutex::new(None),
            }),
        }
    }

    /// 取得可用的访问令牌，必要时刷新。
    ///
    /// `rejected` 是刚被服务器拒绝的令牌。只有当前令牌仍是它时才强制刷新，
    /// 因此多条连接同时被拒绝也只会刷新一次。
    pub async fn access_token(
        &self,
        rejected: Option<&str>,
    ) -> Result<Zeroizing<String>, BrokerError> {
        let inner = self.inner.clone();
        let rejected = rejected.map(|token| Zeroizing::new(token.to_owned()));
        // 放进独立任务：调用者中途取消时，已经轮换的令牌仍会保存。
        tokio::spawn(async move { inner.access_token(rejected).await })
            .await
            .map_err(|_| BrokerError::Interrupted)?
    }

    /// 等待进行中的刷新结束，并确保取得的令牌已经保存。
    pub async fn settle(&self) -> Result<(), StoreError> {
        let mut unsaved = self.inner.unsaved.lock().await;
        if let Some(tokens) = unsaved.as_ref() {
            self.inner.save(tokens).await?;
            *unsaved = None;
        }
        Ok(())
    }
}

impl Inner {
    async fn access_token(
        &self,
        rejected: Option<Zeroizing<String>>,
    ) -> Result<Zeroizing<String>, BrokerError> {
        let mut unsaved = self.unsaved.lock().await;
        if let Some(tokens) = unsaved.as_ref() {
            self.save(tokens).await?;
            *unsaved = None;
        }

        let (access, refresh) = self.load().await?;
        if let Some((token, expires_at)) = access
            && !TokenSet::needs_refresh(expires_at, SystemTime::now())
            && rejected.as_deref() != Some(&*token)
        {
            return Ok(token);
        }
        let refresh =
            refresh.ok_or_else(|| TokenError::ReauthRequired("no refresh token".into()))?;

        let tokens = self
            .client
            .refresh(&self.provider, &self.config, &refresh)
            .await?;
        // 先落盘，再使用。
        let tokens = unsaved.insert(tokens);
        self.save(tokens).await?;
        let token = tokens.access_token.clone();
        *unsaved = None;
        Ok(token)
    }

    #[allow(clippy::type_complexity)]
    async fn load(
        &self,
    ) -> Result<
        (
            Option<(Zeroizing<String>, SystemTime)>,
            Option<Zeroizing<String>>,
        ),
        StoreError,
    > {
        let (vault, account) = (self.vault.clone(), self.account);
        self.db
            .read(move |conn| {
                let access = credentials::get(conn, &vault, account, CredentialField::AccessToken)?;
                let refresh =
                    credentials::get(conn, &vault, account, CredentialField::RefreshToken)?;
                let access = access.map(|c| {
                    let expires = c.expires_at.and_then(|s| u64::try_from(s).ok());
                    let expires = UNIX_EPOCH + Duration::from_secs(expires.unwrap_or(0));
                    (c.value, expires)
                });
                Ok((access, refresh.map(|c| c.value)))
            })
            .await
    }

    async fn save(&self, tokens: &TokenSet) -> Result<(), StoreError> {
        save_tokens(&self.db, &self.vault, self.account, tokens).await
    }
}

async fn save_tokens(
    db: &Db,
    vault: &Vault,
    account: i64,
    tokens: &TokenSet,
) -> Result<(), StoreError> {
    let vault = vault.clone();
    let tokens = TokenSet {
        access_token: tokens.access_token.clone(),
        refresh_token: tokens.refresh_token.clone(),
        expires_at: tokens.expires_at,
    };
    db.write(move |txn| put_tokens(txn, &vault, account, &tokens))
        .await
}

/// 保存令牌，应在事务中调用。服务商没有返回新的 refresh token 时沿用旧值。
pub(crate) fn put_tokens(
    conn: &Connection,
    vault: &Vault,
    account: i64,
    tokens: &TokenSet,
) -> Result<(), StoreError> {
    use CredentialField::{AccessToken, RefreshToken};
    let expires_at = tokens
        .expires_at
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    if let Some(refresh) = &tokens.refresh_token {
        credentials::put(conn, vault, account, RefreshToken, refresh, None)?;
    }
    let access = &tokens.access_token;
    credentials::put(conn, vault, account, AccessToken, access, Some(expires_at))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use ma_auth::{Platform, Providers};
    use ma_net::{Endpoint, Security};
    use ma_store::{AccountSettings, AuthKind, MemoryKeyStore, accounts};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    /// 模拟每次刷新都轮换 refresh token、旧值立即失效的服务器。
    async fn rotating_server(delay: Duration) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/token", listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let counter = count.clone();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = String::new();
                let mut buf = [0u8; 4096];
                while !request.contains("grant_type=refresh_token") {
                    let n = socket.read(&mut buf).await.unwrap();
                    request.push_str(std::str::from_utf8(&buf[..n]).unwrap());
                }
                tokio::time::sleep(delay).await;
                let current = counter.load(Ordering::SeqCst);
                let (status, body) = if request
                    .contains(&format!("refresh_token=refresh-{current}&"))
                {
                    let next = counter.fetch_add(1, Ordering::SeqCst) + 1;
                    let body = format!(
                        r#"{{"access_token":"access-{next}","refresh_token":"refresh-{next}","expires_in":3600}}"#
                    );
                    ("200 OK", body)
                } else {
                    ("400 Bad Request", r#"{"error":"invalid_grant"}"#.to_owned())
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        (url, count)
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        broker: TokenBroker,
    }

    async fn fixture(endpoint: &str) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("t.db")).unwrap();
        let (vault, _) = Vault::open(None, &MemoryKeyStore::default()).unwrap();
        let server = Endpoint {
            host: "h".into(),
            port: 1,
            security: Security::Tls,
        };
        let settings = AccountSettings {
            display_name: None,
            user: "u".into(),
            imap: server.clone(),
            smtp: server,
            auth: AuthKind::Oauth {
                provider: "fastmail".into(),
            },
            proxy: None,
            enabled: true,
            use_idle: true,
        };
        let account = db
            .write(move |txn| accounts::insert(txn, "a@example.com", &settings))
            .await
            .unwrap();
        let expired = TokenSet {
            access_token: Zeroizing::new("access-0".into()),
            refresh_token: Some(Zeroizing::new("refresh-0".into())),
            expires_at: UNIX_EPOCH,
        };
        save_tokens(&db, &vault, account, &expired).await.unwrap();

        let mut provider = Providers::built_in()
            .unwrap()
            .by_id("fastmail")
            .unwrap()
            .clone();
        provider.token_endpoint = endpoint.to_owned();
        let config = provider.client(Platform::Desktop).unwrap().clone();
        let http = ma_net::http_client(&ma_net::client_config().unwrap(), None).unwrap();
        let broker = TokenBroker::new(account, db, vault, TokenClient::new(http), provider, config);
        Fixture { _dir: dir, broker }
    }

    #[tokio::test]
    async fn concurrent_callers_share_one_refresh() {
        let (url, count) = rotating_server(Duration::from_millis(50)).await;
        let f = fixture(&url).await;
        let calls: Vec<_> = (0..8)
            .map(|_| {
                let broker = f.broker.clone();
                tokio::spawn(async move { broker.access_token(None).await })
            })
            .collect();
        for call in calls {
            assert_eq!(*call.await.unwrap().unwrap(), "access-1");
        }
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn rejected_token_is_refreshed_only_once() {
        let (url, count) = rotating_server(Duration::ZERO).await;
        let f = fixture(&url).await;
        assert_eq!(*f.broker.access_token(None).await.unwrap(), "access-1");
        for _ in 0..2 {
            let token = f.broker.access_token(Some("access-1")).await.unwrap();
            assert_eq!(*token, "access-2");
        }
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn cancelled_caller_does_not_lose_the_rotated_token() {
        let (url, count) = rotating_server(Duration::from_millis(100)).await;
        let f = fixture(&url).await;
        let call = tokio::time::timeout(Duration::from_millis(20), f.broker.access_token(None));
        assert!(call.await.is_err());
        // 若丢失了轮换后的令牌，这里会用旧值刷新并得到 invalid_grant。
        assert_eq!(*f.broker.access_token(None).await.unwrap(), "access-1");
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(
            *f.broker.access_token(Some("access-1")).await.unwrap(),
            "access-2"
        );
    }

    #[tokio::test]
    async fn revoked_and_unreachable_are_distinguished() {
        let (url, count) = rotating_server(Duration::ZERO).await;
        let f = fixture(&url).await;
        count.store(9, Ordering::SeqCst);
        assert!(
            f.broker
                .access_token(None)
                .await
                .unwrap_err()
                .requires_login()
        );

        let f = fixture("http://127.0.0.1:1/token").await;
        let err = f.broker.access_token(None).await.unwrap_err();
        assert!(!err.requires_login(), "{err:?}");
    }
}
