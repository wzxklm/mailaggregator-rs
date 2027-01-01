//! 导出和导入账号与两步验证密钥，用于在多台设备之间迁移。
//!
//! 文件用用户设置的导出密码加密。内容包括密码、授权码和 OAuth 令牌，
//! 不包括邮件，导入后重新同步。

use std::collections::HashSet;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ma_auth::Platform;
use ma_store::{
    AccountSettings, AuthKind, CredentialField, StoreError, Vault, accounts, credentials,
    rusqlite::Connection, seal_with_passphrase, unseal_with_passphrase,
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{
    Engine, EngineError, Event, blocking,
    totp::{self, TotpConfig},
};

const FORMAT: &str = "mailaggregator-export";
const VERSION: u32 = 1;
const AAD: &[u8] = b"mailaggregator-export-v1";
/// 导出密码的最短长度。文件可能被离线反复猜测，太短的密码不安全。
pub const MIN_PASSWORD: usize = 8;
/// 远大于实际需要，只用于拒绝明显不是导出文件的大文件。
pub const MAX_FILE: u64 = 20 * 1024 * 1024;

/// 这些服务商每次刷新都会更换 refresh token，两台设备共用同一份令牌时，
/// 其中一台刷新后另一台可能失效，甚至整个授权被吊销。
const ROTATING: &[&str] = &["microsoft", "fastmail"];

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportOptions {
    pub accounts: bool,
    pub totp: bool,
}

/// 导入的结果，界面据此提示用户。
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub accounts_added: usize,
    /// 本机已有同一邮箱，没有导入。
    pub accounts_existing: Vec<String>,
    /// 本机不支持该账号的登录方式，没有导入。
    pub accounts_unsupported: Vec<String>,
    /// 与原设备共用令牌，建议重新登录。
    pub relogin_advised: Vec<String>,
    /// 令牌由另一个客户端签发，本机无法使用，必须重新登录。
    pub relogin_required: Vec<String>,
    pub totp_added: usize,
    /// 本机已有完全相同的条目。
    pub totp_existing: usize,
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    format: String,
    version: u32,
    /// 盐、随机数和密文，Base64 编码。
    data: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Payload {
    #[serde(default)]
    accounts: Vec<ExportedAccount>,
    #[serde(default)]
    totp: Vec<ExportedTotp>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportedAccount {
    email: String,
    settings: AccountSettings,
    password: Option<Zeroizing<String>>,
    refresh_token: Option<Zeroizing<String>>,
    access_token: Option<Zeroizing<String>>,
    /// 访问令牌的过期时间，UTC 秒。
    access_expires_at: Option<i64>,
    /// 签发令牌的客户端。换了客户端后，令牌在新设备上无法刷新。
    client_id: Option<String>,
    /// `settings` 中不含代理密码。
    proxy_password: Option<Zeroizing<String>>,
}

#[derive(Serialize, Deserialize)]
struct ExportedTotp {
    #[serde(flatten)]
    config: TotpConfig,
    secret: Zeroizing<String>,
}

impl Engine {
    /// 生成加密的导出文件内容。
    pub async fn export_data(
        &self,
        password: Zeroizing<String>,
        options: ExportOptions,
    ) -> Result<Vec<u8>, EngineError> {
        if password.chars().count() < MIN_PASSWORD {
            return Err(EngineError::ExportPasswordShort);
        }
        let vault = self.shared().vault()?;
        let mut payload = Payload::default();
        if options.accounts {
            let mut clients = Vec::new();
            for account in self.accounts().await? {
                // 进行中的刷新可能刚换了令牌，先等它写入，否则会导出已经作废的旧值。
                self.shared().settle_broker(account.id).await?;
                if let AuthKind::Oauth { provider } = &account.settings.auth
                    && let Some(client) = self.client_id(provider)
                {
                    clients.push((account.id, client));
                }
            }
            payload.accounts = self
                .shared()
                .db
                .read(move |conn| export_accounts(conn, &vault, &clients))
                .await?;
        }
        if options.totp {
            let vault = self.shared().vault()?;
            payload.totp = self
                .shared()
                .db
                .read(move |conn| {
                    Ok(totp::entries(conn, &vault)?
                        .into_iter()
                        .map(|(_, config, secret)| ExportedTotp { config, secret })
                        .collect())
                })
                .await?;
        }
        tracing::info!(
            accounts = payload.accounts.len(),
            totp = payload.totp.len(),
            "导出"
        );
        let plain =
            Zeroizing::new(serde_json::to_vec(&payload).map_err(|_| EngineError::ExportFormat)?);
        let sealed = blocking(move || seal_with_passphrase(&password, AAD, &plain)).await??;
        let envelope = Envelope {
            format: FORMAT.into(),
            version: VERSION,
            data: STANDARD.encode(sealed),
        };
        serde_json::to_vec_pretty(&envelope).map_err(|_| EngineError::ExportFormat)
    }

    /// 导入文件。全部写入同一个事务，出错时不会留下一半的数据。
    pub async fn import_data(
        &self,
        file: &[u8],
        password: Zeroizing<String>,
    ) -> Result<ImportReport, EngineError> {
        let envelope: Envelope =
            serde_json::from_slice(file).map_err(|_| EngineError::ExportFormat)?;
        if envelope.format != FORMAT || envelope.version > VERSION {
            return Err(EngineError::ExportFormat);
        }
        let sealed = STANDARD
            .decode(envelope.data)
            .map_err(|_| EngineError::ExportFormat)?;
        let plain = blocking(move || unseal_with_passphrase(&password, AAD, &sealed))
            .await?
            .map_err(|_| EngineError::ExportPassword)?;
        let payload: Payload =
            serde_json::from_slice(&plain).map_err(|_| EngineError::ExportFormat)?;

        let vault = self.shared().vault()?;
        let existing: HashSet<String> = self
            .accounts()
            .await?
            .into_iter()
            .map(|account| account.email.to_lowercase())
            .collect();
        let mut report = ImportReport::default();
        let mut accounts: Vec<ExportedAccount> = Vec::new();
        for mut account in payload.accounts {
            let email = account.email.trim().to_owned();
            if email.is_empty() {
                return Err(EngineError::ExportFormat);
            }
            if existing.contains(&email.to_lowercase())
                || accounts
                    .iter()
                    .any(|other| other.email.eq_ignore_ascii_case(&email))
            {
                report.accounts_existing.push(email);
                continue;
            }
            if let AuthKind::Oauth { provider } = &account.settings.auth {
                // 服务商未知、主机不属于它，或本机没有可用的客户端，都无法登录。
                let client = self
                    .check_provider(&account.settings)
                    .ok()
                    .and_then(|_| self.client_id(provider));
                let Some(client) = client else {
                    report.accounts_unsupported.push(email);
                    continue;
                };
                if account.client_id.as_deref() != Some(client.as_str()) {
                    // 留着无法刷新的令牌只会反复失败，不如直接要求重新登录。
                    account.refresh_token = None;
                    account.access_token = None;
                    account.access_expires_at = None;
                    report.relogin_required.push(email.clone());
                } else if ROTATING.contains(&provider.as_str()) {
                    report.relogin_advised.push(email.clone());
                }
            }
            account.email = email;
            accounts.push(account);
        }
        let mut entries = Vec::with_capacity(payload.totp.len());
        for entry in payload.totp {
            totp::check(&entry.config).map_err(|_| EngineError::ExportFormat)?;
            let secret =
                totp::normalize_secret(&entry.secret).map_err(|_| EngineError::ExportFormat)?;
            entries.push(ExportedTotp {
                config: entry.config,
                secret,
            });
        }

        let (ids, totp_added, totp_existing) = self
            .shared()
            .db
            .write(move |txn| {
                let ids = accounts
                    .iter()
                    .map(|account| import_account(txn, &vault, account))
                    .collect::<Result<Vec<_>, _>>()?;
                let (added, existing) = import_totp(txn, &vault, &entries)?;
                Ok((ids, added, existing))
            })
            .await?;
        report.accounts_added = ids.len();
        report.totp_added = totp_added;
        report.totp_existing = totp_existing;
        for id in ids {
            self.start_account(id).await?;
        }
        if report.accounts_added > 0 {
            self.shared().emit(Event::AccountsChanged);
        }
        tracing::info!(
            accounts = report.accounts_added,
            existing = report.accounts_existing.len(),
            unsupported = report.accounts_unsupported.len(),
            totp = report.totp_added,
            "导入"
        );
        Ok(report)
    }

    /// 本机该服务商使用的客户端。
    fn client_id(&self, provider: &str) -> Option<String> {
        let provider = self.shared().provider(provider).ok()?;
        Some(provider.client(Platform::current())?.client_id.clone())
    }
}

fn export_accounts(
    conn: &Connection,
    vault: &Vault,
    clients: &[(i64, String)],
) -> Result<Vec<ExportedAccount>, StoreError> {
    use CredentialField::{AccessToken, Password, ProxyPassword, RefreshToken};
    accounts::list(conn)?
        .into_iter()
        .map(|account| {
            let id = account.id;
            let access = credentials::get(conn, vault, id, AccessToken)?;
            let client_id = clients
                .iter()
                .find(|(account, _)| *account == id)
                .map(|(_, client)| client.clone());
            Ok(ExportedAccount {
                email: account.email,
                settings: account.settings,
                password: credentials::get(conn, vault, id, Password)?.map(|c| c.value),
                refresh_token: credentials::get(conn, vault, id, RefreshToken)?.map(|c| c.value),
                access_expires_at: access.as_ref().and_then(|c| c.expires_at),
                access_token: access.map(|c| c.value),
                client_id,
                proxy_password: credentials::get(conn, vault, id, ProxyPassword)?.map(|c| c.value),
            })
        })
        .collect()
}

fn import_account(
    conn: &Connection,
    vault: &Vault,
    account: &ExportedAccount,
) -> Result<i64, StoreError> {
    use CredentialField::{AccessToken, Password, ProxyPassword, RefreshToken};
    let id = accounts::insert(conn, &account.email, &account.settings)?;
    let fields = [
        (Password, &account.password, None),
        (RefreshToken, &account.refresh_token, None),
        (ProxyPassword, &account.proxy_password, None),
        (
            AccessToken,
            &account.access_token,
            account.access_expires_at,
        ),
    ];
    for (field, value, expires_at) in fields {
        if let Some(value) = value {
            credentials::put(conn, vault, id, field, value, expires_at)?;
        }
    }
    Ok(id)
}

/// 返回新增和已存在的条目数。`entries` 已检查并规范化。
fn import_totp(
    conn: &Connection,
    vault: &Vault,
    entries: &[ExportedTotp],
) -> Result<(usize, usize), StoreError> {
    let mut known: Vec<(TotpConfig, Zeroizing<String>)> = totp::entries(conn, vault)?
        .into_iter()
        .map(|(_, config, secret)| (config, secret))
        .collect();
    let (mut added, mut existing) = (0, 0);
    for entry in entries {
        let same = |(config, secret): &(TotpConfig, Zeroizing<String>)| {
            *config == entry.config && *secret == entry.secret
        };
        if known.iter().any(same) {
            existing += 1;
            continue;
        }
        totp::insert(conn, vault, &entry.config, &entry.secret)?;
        known.push((entry.config.clone(), entry.secret.clone()));
        added += 1;
    }
    Ok((added, existing))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ma_auth::Providers;
    use ma_net::{Endpoint, Security, Socks5Proxy};
    use ma_store::{KeyStore, MemoryKeyStore};

    use super::*;

    const PASSWORD: &str = "correct horse";

    async fn engine(dir: &tempfile::TempDir, providers: Providers) -> Engine {
        let store: Arc<dyn KeyStore> = Arc::new(MemoryKeyStore::default());
        let tls = ma_net::client_config().unwrap();
        Engine::open_with(dir.path(), move || Ok(store), tls, providers)
            .await
            .unwrap()
    }

    fn settings(host: &str, auth: AuthKind) -> AccountSettings {
        let endpoint = |port| Endpoint {
            host: host.into(),
            port,
            security: Security::Tls,
        };
        AccountSettings {
            display_name: Some("测试".into()),
            user: "me".into(),
            imap: endpoint(993),
            smtp: endpoint(465),
            auth,
            proxy: None,
            // 测试中不连接服务器。
            enabled: false,
            use_idle: true,
        }
    }

    /// 绕过登录检查直接写入账号。
    async fn add(
        engine: &Engine,
        email: &str,
        settings: AccountSettings,
        secrets: &[(CredentialField, &str)],
    ) {
        let vault = engine.shared().vault().unwrap();
        let email = email.to_owned();
        let secrets: Vec<_> = secrets.iter().map(|(f, v)| (*f, (*v).to_owned())).collect();
        engine
            .shared()
            .db
            .write(move |txn| {
                let id = accounts::insert(txn, &email, &settings)?;
                for (field, value) in secrets {
                    let expires = (field == CredentialField::AccessToken).then_some(1_900_000_000);
                    credentials::put(txn, &vault, id, field, &value, expires)?;
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    async fn secret(
        engine: &Engine,
        email: &str,
        field: CredentialField,
    ) -> Option<(String, Option<i64>)> {
        let vault = engine.shared().vault().unwrap();
        let id = engine
            .accounts()
            .await
            .unwrap()
            .into_iter()
            .find(|a| a.email == email)?
            .id;
        engine
            .shared()
            .db
            .read(move |conn| credentials::get(conn, &vault, id, field))
            .await
            .unwrap()
            .map(|c| (c.value.to_string(), c.expires_at))
    }

    fn microsoft() -> AuthKind {
        AuthKind::Oauth {
            provider: "microsoft".into(),
        }
    }

    async fn source() -> (tempfile::TempDir, Engine) {
        use CredentialField::{AccessToken, Password, RefreshToken};
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(&dir, Providers::built_in().unwrap()).await;
        add(
            &engine,
            "a@qq.com",
            settings("imap.qq.com", AuthKind::Password),
            &[(Password, "auth-code")],
        )
        .await;
        add(
            &engine,
            "b@outlook.com",
            settings("outlook.office365.com", microsoft()),
            &[(RefreshToken, "refresh-1"), (AccessToken, "access-1")],
        )
        .await;
        let config = TotpConfig {
            issuer: "GitHub".into(),
            label: "me".into(),
            algorithm: crate::Algorithm::Sha256,
            digits: 8,
            period: 60,
        };
        engine
            .add_totp(config, "JBSW Y3DP EHPK 3PXP".to_owned().into())
            .await
            .unwrap();
        (dir, engine)
    }

    fn all() -> ExportOptions {
        ExportOptions {
            accounts: true,
            totp: true,
        }
    }

    #[tokio::test]
    async fn moves_accounts_and_codes_to_another_device() {
        use CredentialField::{AccessToken, Password, RefreshToken};
        let (_a, from) = source().await;
        let file = from
            .export_data(PASSWORD.to_owned().into(), all())
            .await
            .unwrap();
        let text = String::from_utf8(file.clone()).unwrap();
        for secret in [
            "auth-code",
            "refresh-1",
            "access-1",
            "JBSWY3DP",
            "qq.com",
            "GitHub",
        ] {
            assert!(!text.contains(secret), "{secret} 出现在文件中");
        }

        let dir = tempfile::tempdir().unwrap();
        let to = engine(&dir, Providers::built_in().unwrap()).await;
        let report = to
            .import_data(&file, PASSWORD.to_owned().into())
            .await
            .unwrap();
        assert_eq!(report.accounts_added, 2);
        assert_eq!(report.relogin_advised, ["b@outlook.com"]);
        assert!(report.relogin_required.is_empty());
        assert_eq!(report.totp_added, 1);

        let imported = to.accounts().await.unwrap();
        let original = from.accounts().await.unwrap();
        let settings = |list: &[ma_store::Account]| -> Vec<_> {
            list.iter()
                .map(|a| (a.email.clone(), a.settings.clone()))
                .collect()
        };
        assert_eq!(settings(&imported), settings(&original));
        assert_eq!(
            secret(&to, "a@qq.com", Password).await.unwrap().0,
            "auth-code"
        );
        assert_eq!(
            secret(&to, "b@outlook.com", RefreshToken).await.unwrap().0,
            "refresh-1"
        );
        assert_eq!(
            secret(&to, "b@outlook.com", AccessToken).await.unwrap(),
            ("access-1".to_owned(), Some(1_900_000_000))
        );
        let codes = |list: Vec<crate::TotpCode>| -> Vec<_> {
            list.into_iter().map(|c| (c.config, c.code)).collect()
        };
        assert_eq!(
            codes(to.totp_codes().await.unwrap()),
            codes(from.totp_codes().await.unwrap())
        );

        // 再导入一次，全部跳过。
        let again = to
            .import_data(&file, PASSWORD.to_owned().into())
            .await
            .unwrap();
        assert_eq!(again.accounts_added, 0);
        assert_eq!(again.accounts_existing, ["a@qq.com", "b@outlook.com"]);
        assert_eq!((again.totp_added, again.totp_existing), (0, 1));
        assert_eq!(to.totp_codes().await.unwrap().len(), 1);
    }

    fn proxy(username: Option<&str>, password: Option<&str>) -> Option<Socks5Proxy> {
        Some(Socks5Proxy {
            host: "proxy.example".into(),
            port: 1080,
            username: username.map(Into::into),
            password: password.map(|p| p.to_owned().into()),
        })
    }

    #[tokio::test]
    async fn proxy_password_is_kept_replaced_and_removed() {
        use CredentialField::ProxyPassword;
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(&dir, Providers::built_in().unwrap()).await;
        let email = "a@qq.com";
        add(
            &engine,
            email,
            settings("imap.qq.com", AuthKind::Password),
            &[],
        )
        .await;
        let id = engine.accounts().await.unwrap()[0].id;
        let save = async |proxy| {
            let settings = AccountSettings {
                proxy,
                ..settings("imap.qq.com", AuthKind::Password)
            };
            engine.update_account(id, settings).await.unwrap();
            secret(&engine, email, ProxyPassword).await.map(|s| s.0)
        };
        let resolved = async || {
            let mut settings = engine.accounts().await.unwrap().remove(0).settings;
            let result = engine.shared().unseal_proxy(id, &mut settings).await;
            result.map(|()| {
                settings
                    .proxy
                    .and_then(|p| p.password.map(|p| p.to_string()))
            })
        };

        let first = save(proxy(Some("u"), Some("proxy-secret"))).await;
        assert_eq!(first.as_deref(), Some("proxy-secret"));
        assert_eq!(resolved().await.unwrap().as_deref(), Some("proxy-secret"));
        // 界面得到的账号不含密码，原样提交时不能丢失已保存的密码。
        let shown = serde_json::to_string(&engine.accounts().await.unwrap()).unwrap();
        assert!(shown.contains("\"username\":\"u\"") && !shown.contains("secret"));
        let kept = save(proxy(Some("u"), None)).await;
        assert_eq!(kept.as_deref(), Some("proxy-secret"));
        engine.set_enabled(id, false).await.unwrap();
        assert!(secret(&engine, email, ProxyPassword).await.is_some());

        let replaced = save(proxy(Some("u"), Some("other"))).await;
        assert_eq!(replaced.as_deref(), Some("other"));
        assert_eq!(save(proxy(None, None)).await, None);
        assert_eq!(resolved().await.unwrap(), None);

        // 有用户名却没有密码，须由用户重新填写，不能当作不需要登录。
        save(proxy(Some("u"), None)).await;
        let err = resolved().await.unwrap_err();
        assert_eq!((err.code(), err.requires_login()), ("proxy_password", true));
        save(proxy(Some("u"), Some("again"))).await;
        assert_eq!(save(None).await, None);
    }

    /// 依次用 `replies` 回答每个连接的 SOCKS5 协商，最后一个重复使用。
    async fn socks_replies(replies: &'static [u8]) -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let last = *replies.last().unwrap();
            let mut replies = replies.iter().copied();
            loop {
                let (mut client, _) = listener.accept().await.unwrap();
                let reply = replies.next().unwrap_or(last);
                let _ = client.read(&mut [0; 16]).await;
                let _ = client.write_all(&[5, reply]).await;
            }
        });
        port
    }

    #[tokio::test]
    async fn refused_proxy_login_is_explained_for_browser_accounts() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(&dir, Providers::built_in().unwrap()).await;
        let proxy = |port| {
            Some(Socks5Proxy {
                host: "127.0.0.1".into(),
                port,
                username: Some("u".into()),
                password: Some("p".to_owned().into()),
            })
        };
        // 内置的服务商不需要联网查找，但同样要先检查代理，否则授权完成后才会失败。
        let refusing = proxy(socks_replies(&[0xff]).await);
        let found = engine.discover("me@fastmail.com", refusing.as_ref()).await;
        assert_eq!(found.unwrap_err().code(), "proxy_auth");
        let settings = AccountSettings {
            proxy: refusing,
            ..settings("outlook.office365.com", microsoft())
        };
        let added = engine
            .add_with_oauth("c@outlook.com", settings.clone(), |_| {
                panic!("不应打开浏览器")
            })
            .await;
        assert_eq!(added.unwrap_err().code(), "proxy_auth");

        // 起初可用，刷新令牌时代理已经拒绝登录。
        let settings = AccountSettings {
            proxy: proxy(socks_replies(&[0, 0xff]).await),
            ..settings
        };
        let secrets = [
            (CredentialField::RefreshToken, "refresh"),
            (CredentialField::ProxyPassword, "p"),
        ];
        add(&engine, "b@outlook.com", settings, &secrets).await;
        let id = engine.accounts().await.unwrap()[0].id;
        let err = engine.connector(id).await.unwrap().imap().await;
        assert_eq!(err.err().unwrap().code(), "proxy_auth");
    }

    #[tokio::test]
    async fn proxy_login_moves_with_the_account() {
        let dir = tempfile::tempdir().unwrap();
        let from = engine(&dir, Providers::built_in().unwrap()).await;
        let with_proxy = AccountSettings {
            proxy: proxy(Some("proxy-user"), None),
            ..settings("imap.qq.com", AuthKind::Password)
        };
        add(
            &from,
            "a@qq.com",
            with_proxy.clone(),
            &[(CredentialField::ProxyPassword, "proxy-secret")],
        )
        .await;
        let file = from
            .export_data(PASSWORD.to_owned().into(), all())
            .await
            .unwrap();
        let text = String::from_utf8(file.clone()).unwrap();
        assert!(!text.contains("proxy-secret") && !text.contains("proxy-user"));

        let dir = tempfile::tempdir().unwrap();
        let to = engine(&dir, Providers::built_in().unwrap()).await;
        to.import_data(&file, PASSWORD.to_owned().into())
            .await
            .unwrap();
        assert_eq!(to.accounts().await.unwrap()[0].settings, with_proxy);
        let moved = secret(&to, "a@qq.com", CredentialField::ProxyPassword).await;
        assert_eq!(moved.unwrap().0, "proxy-secret");
    }

    #[tokio::test]
    async fn rejects_wrong_password_and_damaged_files() {
        let (_a, from) = source().await;
        let short = from.export_data("short".to_owned().into(), all()).await;
        assert!(matches!(short, Err(EngineError::ExportPasswordShort)));
        let file = from
            .export_data(PASSWORD.to_owned().into(), all())
            .await
            .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let to = engine(&dir, Providers::built_in().unwrap()).await;
        let code = |result: Result<ImportReport, EngineError>| result.unwrap_err().code();
        assert_eq!(
            code(
                to.import_data(&file, "wrong password".to_owned().into())
                    .await
            ),
            "export_password"
        );

        let mut envelope: Envelope = serde_json::from_slice(&file).unwrap();
        let mut data = STANDARD.decode(&envelope.data).unwrap();
        *data.last_mut().unwrap() ^= 1;
        envelope.data = STANDARD.encode(data);
        let tampered = serde_json::to_vec(&envelope).unwrap();
        assert_eq!(
            code(to.import_data(&tampered, PASSWORD.to_owned().into()).await),
            "export_password"
        );

        let mut newer: Envelope = serde_json::from_slice(&file).unwrap();
        newer.version = VERSION + 1;
        let newer = serde_json::to_vec(&newer).unwrap();
        assert_eq!(
            code(to.import_data(&newer, PASSWORD.to_owned().into()).await),
            "export_format"
        );
        assert_eq!(
            code(
                to.import_data(b"not json", PASSWORD.to_owned().into())
                    .await
            ),
            "export_format"
        );

        // 失败的导入不留下任何数据。
        assert!(to.accounts().await.unwrap().is_empty());
        assert!(to.totp_codes().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn tokens_from_another_client_require_a_new_login() {
        let (_a, from) = source().await;
        let file = from
            .export_data(PASSWORD.to_owned().into(), all())
            .await
            .unwrap();
        let built_in = Providers::built_in().unwrap();
        let client = &built_in.by_id("microsoft").unwrap().clients[0].client_id;
        let json =
            include_str!("../../auth/providers.json").replace(client.as_str(), "other-client");
        let dir = tempfile::tempdir().unwrap();
        let to = engine(&dir, Providers::from_json(&json).unwrap()).await;
        let report = to
            .import_data(&file, PASSWORD.to_owned().into())
            .await
            .unwrap();
        assert_eq!(report.relogin_required, ["b@outlook.com"]);
        assert!(report.relogin_advised.is_empty());
        assert!(
            secret(&to, "b@outlook.com", CredentialField::RefreshToken)
                .await
                .is_none()
        );
        assert_eq!(report.accounts_added, 2);
    }

    #[tokio::test]
    async fn exports_only_what_was_chosen() {
        let (_a, from) = source().await;
        let options = ExportOptions {
            accounts: false,
            totp: true,
        };
        let file = from
            .export_data(PASSWORD.to_owned().into(), options)
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let to = engine(&dir, Providers::built_in().unwrap()).await;
        let report = to
            .import_data(&file, PASSWORD.to_owned().into())
            .await
            .unwrap();
        assert_eq!((report.accounts_added, report.totp_added), (0, 1));
        assert!(to.accounts().await.unwrap().is_empty());
    }
}
