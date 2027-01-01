//! 应用核心的唯一入口。不依赖界面框架，可以在没有窗口的后台进程中运行。

mod account;
mod ai;
mod broker;
mod compose;
mod connect;
mod error;
mod event;
mod http;
mod operate;
mod read;
mod shared;
mod sync;
mod totp;
mod transfer;
mod update;
mod worker;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use ma_auth::Providers;
use ma_store::{
    Account, Db, KeyStore, KeyStoreError, MemoryKeyStore, SealContext, StoreError, Vault,
    VaultError, VaultMeta, accounts, rusqlite::OptionalExtension, settings,
};
use rustls::ClientConfig;
use serde::{Serialize, de::DeserializeOwned};
use tokio::sync::{broadcast, watch};

use crate::{
    connect::Connector,
    shared::{Shared, lock},
    worker::{Handle, Jobs, Worker, now_millis},
};

pub use account::{Discovery, OauthOption};
pub use ai::{AiResult, AiSettings, AiTask};
pub use broker::{BrokerError, TokenBroker};
pub use compose::{Draft, File, Language, Prefilled, Quote, ReplyKind, SentCopy};
pub use error::EngineError;
pub use event::{AccountState, Event, Problem};
pub use read::{MessageView, image_type};
pub use totp::{Algorithm, TotpCode, TotpConfig};
pub use transfer::{
    ExportOptions, ImportReport, MAX_FILE as MAX_EXPORT_FILE, MIN_PASSWORD as MIN_EXPORT_PASSWORD,
};
pub use update::{AndroidPackage, UPDATE_TEST_BUILD, Update, release_page};

pub use base64;
pub use ma_mail;
pub use ma_net;
pub use ma_store;

/// 保险箱状态，界面据此决定是否提示用户。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultStatus {
    Unlocked,
    /// 系统密钥库被锁定，解锁后可重试。
    Locked,
    /// 没有系统密钥库，需要用户选择其他保存方式。
    Unavailable,
    /// 需要输入主密码。
    PassphraseRequired,
    /// 主密钥丢失，需要重新登录所有账号。
    KeyLost,
}

/// 登录信息靠什么保护，决定重启应用后用户需要做什么。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Protection {
    SystemKeystore,
    Passphrase,
    /// 只在本次运行期间有效。
    Session,
}

#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

struct Inner {
    shared: Arc<Shared>,
    workers: Mutex<HashMap<i64, Handle>>,
    /// 递增即取消正在进行的浏览器授权。
    authorization: watch::Sender<u64>,
}

impl Engine {
    /// 打开数据目录。保险箱无法解锁不算失败，状态见 [`Engine::vault_status`]。
    ///
    /// `open_keystore` 可能因系统解锁提示而长时间阻塞，会在阻塞线程中调用。
    pub async fn open<F>(data_dir: &Path, open_keystore: F) -> Result<Self, EngineError>
    where
        F: FnOnce() -> Result<Arc<dyn KeyStore>, KeyStoreError> + Send + 'static,
    {
        let tls = blocking(ma_net::client_config).await??;
        Self::open_with(data_dir, open_keystore, tls, Providers::built_in()?).await
    }

    /// 指定 TLS 配置和 OAuth 提供商，供测试使用。
    pub async fn open_with<F>(
        data_dir: &Path,
        open_keystore: F,
        tls: Arc<ClientConfig>,
        providers: Providers,
    ) -> Result<Self, EngineError>
    where
        F: FnOnce() -> Result<Arc<dyn KeyStore>, KeyStoreError> + Send + 'static,
    {
        let path = prepare_data_dir(data_dir)?;
        let db = blocking(move || Db::open(&path)).await??;
        let vault = open_vault(&db, open_keystore).await?;
        let engine = Self {
            inner: Arc::new(Inner {
                shared: Arc::new(Shared::new(db, vault, tls, providers)),
                workers: Mutex::default(),
                authorization: watch::channel(0).0,
            }),
        };
        for account in engine.accounts().await? {
            engine.spawn(account);
        }
        Ok(engine)
    }

    fn shared(&self) -> &Arc<Shared> {
        &self.inner.shared
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.shared().events.subscribe()
    }

    /// 各账号当前的状态。
    pub fn states(&self) -> HashMap<i64, AccountState> {
        self.shared().states()
    }

    /// 是否在后台保持同步。关闭后仍响应用户操作。
    pub fn set_live(&self, live: bool) {
        let changed = self.shared().live.send_if_modified(|current| {
            let changed = *current != live;
            *current = live;
            changed
        });
        if changed && live {
            let weak = Arc::downgrade(self.shared());
            tokio::spawn(async move { watch_clock(weak).await });
        }
    }

    /// 网络恢复或系统唤醒后调用，立即重新连接。
    pub fn network_changed(&self) {
        self.shared().network.send_modify(|count| *count += 1);
    }

    /// 停止全部账号任务，并等待令牌落盘。
    pub async fn shutdown(&self) {
        self.set_live(false);
        let ids: Vec<i64> = lock(&self.inner.workers).keys().copied().collect();
        for id in ids {
            if let Err(err) = self.stop_account(id).await {
                tracing::warn!(account = id, error = %err.log_text(), "停止账号时出错");
            }
        }
    }

    async fn account(&self, id: i64) -> Result<Account, EngineError> {
        Ok(self
            .shared()
            .db
            .read(move |conn| accounts::get(conn, id))
            .await?)
    }

    async fn connector(&self, id: i64) -> Result<Connector, EngineError> {
        let account = self.account(id).await?;
        Ok(Connector::new(self.shared().clone(), account))
    }

    fn jobs(&self, account: i64) -> Result<Jobs, EngineError> {
        lock(&self.inner.workers)
            .get(&account)
            .map(Handle::jobs)
            .ok_or(EngineError::Store(StoreError::NotFound))
    }

    fn spawn(&self, account: Account) {
        let id = account.id;
        let handle = Worker::spawn(self.shared().clone(), account);
        lock(&self.inner.workers).insert(id, handle);
    }

    async fn start_account(&self, id: i64) -> Result<(), EngineError> {
        let account = self.account(id).await?;
        self.spawn(account);
        Ok(())
    }

    async fn stop_account(&self, id: i64) -> Result<(), EngineError> {
        let handle = lock(&self.inner.workers).remove(&id);
        if let Some(handle) = handle {
            handle.stop().await;
        }
        self.shared().retire_broker(id).await
    }

    /// 重新尝试用系统密钥库解锁，例如用户刚刚解锁了它。
    pub async fn unlock<F>(&self, open_keystore: F) -> Result<VaultStatus, EngineError>
    where
        F: FnOnce() -> Result<Arc<dyn KeyStore>, KeyStoreError> + Send + 'static,
    {
        if self.vault_status() != VaultStatus::Unlocked {
            let vault = open_vault(&self.shared().db, open_keystore).await?;
            self.unlocked(vault);
        }
        Ok(self.vault_status())
    }

    /// 输入主密码解锁。
    pub async fn unlock_with_passphrase(&self, passphrase: String) -> Result<(), EngineError> {
        let meta = self.vault_meta().await?.ok_or(EngineError::Locked)?;
        let vault = blocking(move || Vault::open_with_passphrase(&meta, &passphrase)).await??;
        self.unlocked(Ok(vault));
        Ok(())
    }

    /// 没有系统密钥库时，改用主密码保护。只能用于全新的数据目录。
    pub async fn create_passphrase(&self, passphrase: String) -> Result<(), EngineError> {
        self.ensure_unprotected().await?;
        let (vault, meta) = blocking(move || Vault::create_with_passphrase(&passphrase)).await??;
        self.shared()
            .db
            .write(move |txn| Ok(meta.save(txn)?))
            .await?;
        self.unlocked(Ok(vault));
        Ok(())
    }

    /// 只在本次运行期间保存登录信息，重启后需要重新登录。
    pub async fn use_session_only(&self) -> Result<(), EngineError> {
        self.ensure_unprotected().await?;
        let (vault, _) = Vault::open(None, &MemoryKeyStore::default())?;
        self.unlocked(Ok(vault));
        Ok(())
    }

    /// 主密钥已经丢失时重新开始。所有账号都需要重新登录，邮件和设置保留。
    pub async fn reset_vault<F>(&self, open_keystore: F) -> Result<VaultStatus, EngineError>
    where
        F: FnOnce() -> Result<Arc<dyn KeyStore>, KeyStoreError> + Send + 'static,
    {
        // 密钥库暂时不可用时绝不能走到这里，否则会毁掉仍然有效的凭据。
        if self.vault_status() != VaultStatus::KeyLost {
            return Err(EngineError::Locked);
        }
        let (vault, meta) = blocking(move || {
            let store = open_keystore().map_err(VaultError::from)?;
            store.delete().map_err(VaultError::from)?;
            Vault::open(None, store.as_ref())
        })
        .await??;
        self.shared()
            .db
            .write(move |txn| {
                txn.execute("DELETE FROM credentials", [])?;
                txn.execute("DELETE FROM vault_meta", [])?;
                Ok(meta.save(txn)?)
            })
            .await?;
        self.unlocked(Ok(vault));
        Ok(self.vault_status())
    }

    pub async fn protection(&self) -> Result<Protection, EngineError> {
        Ok(match self.vault_meta().await? {
            None => Protection::Session,
            Some(meta) if meta.protection == ma_store::Protection::Passphrase => {
                Protection::Passphrase
            }
            Some(_) => Protection::SystemKeystore,
        })
    }

    fn unlocked(&self, vault: Result<Vault, VaultStatus>) {
        self.shared().set_vault(vault);
        // 让因未解锁而等待的账号立即重试。
        self.network_changed();
    }

    async fn vault_meta(&self) -> Result<Option<VaultMeta>, EngineError> {
        Ok(self
            .shared()
            .db
            .read(|conn| Ok(VaultMeta::load(conn)?))
            .await?)
    }

    async fn ensure_unprotected(&self) -> Result<(), EngineError> {
        let unavailable = self.vault_status() == VaultStatus::Unavailable;
        if !unavailable || self.vault_meta().await?.is_some() {
            return Err(EngineError::Locked);
        }
        Ok(())
    }

    /// 读取界面等上层保存的设置，不存在时返回默认值。
    pub async fn setting<T>(&self, key: &'static str) -> Result<T, EngineError>
    where
        T: DeserializeOwned + Default + Send + 'static,
    {
        Ok(self
            .shared()
            .db
            .read(move |conn| settings::get(conn, key))
            .await?)
    }

    pub async fn set_setting<T>(&self, key: &'static str, value: T) -> Result<(), EngineError>
    where
        T: Serialize + Send + 'static,
    {
        Ok(self
            .shared()
            .db
            .write(move |txn| settings::put(txn, key, &value))
            .await?)
    }

    pub fn vault_status(&self) -> VaultStatus {
        match self.shared().vault_result() {
            Ok(_) => VaultStatus::Unlocked,
            Err(status) => status,
        }
    }

    /// 端到端自检：解密上一次写入的计数器，加一后重新加密保存。
    ///
    /// 返回累计次数。跨进程递增说明密钥库、加密和数据库都工作正常。
    pub async fn self_check(&self) -> Result<u32, EngineError> {
        const KEY: &str = "self_check";
        const CONTEXT: SealContext<'static> = SealContext {
            scope: "settings",
            id: 0,
            field: KEY,
        };
        let vault = self.shared().vault()?;
        let count = self
            .shared()
            .db
            .write(move |txn| {
                let stored: Option<String> = txn
                    .query_row("SELECT value FROM settings WHERE key = ?1", [KEY], |row| {
                        row.get(0)
                    })
                    .optional()?;
                let previous = match stored {
                    None => Ok(0),
                    Some(text) => unseal_count(&vault, CONTEXT, &text),
                };
                let next = match previous {
                    Ok(count) => count + 1,
                    Err(err) => return Ok(Err(err)),
                };
                let sealed = match vault.seal(CONTEXT, &next.to_string()) {
                    Ok(sealed) => BASE64_STANDARD.encode(sealed),
                    Err(err) => return Ok(Err(err)),
                };
                txn.execute(
                    "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
                    [KEY, &sealed],
                )?;
                Ok(Ok(next))
            })
            .await??;
        Ok(count)
    }
}

/// 打开保险箱。无法解锁时返回原因，其他故障返回错误。
async fn open_vault<F>(db: &Db, open_keystore: F) -> Result<Result<Vault, VaultStatus>, EngineError>
where
    F: FnOnce() -> Result<Arc<dyn KeyStore>, KeyStoreError> + Send + 'static,
{
    let meta = db.read(|conn| Ok(VaultMeta::load(conn)?)).await?;
    let is_new = meta.is_none();
    let opened = blocking(move || {
        // 使用主密码时与系统密钥库无关，它不可用也能解锁。
        if meta
            .as_ref()
            .is_some_and(|meta| meta.protection == ma_store::Protection::Passphrase)
        {
            return Err(VaultError::PassphraseRequired);
        }
        let store = open_keystore().map_err(VaultError::from)?;
        Vault::open(meta, store.as_ref())
    })
    .await?;
    match opened {
        Ok((vault, meta)) => {
            if is_new {
                db.write(move |txn| Ok(meta.save(txn)?)).await?;
            }
            Ok(Ok(vault))
        }
        Err(err) => {
            let status = status_of(&err).ok_or(err)?;
            tracing::warn!(?status, "保险箱未解锁");
            Ok(Err(status))
        }
    }
}

/// 系统休眠时计时器会停止。发现时钟明显跳动，就说明刚刚唤醒，需要重新连接。
async fn watch_clock(shared: std::sync::Weak<Shared>) {
    const STEP: Duration = Duration::from_secs(20);
    loop {
        let before = now_millis();
        tokio::time::sleep(STEP).await;
        let Some(shared) = shared.upgrade() else {
            return;
        };
        if !*shared.live.borrow() {
            return;
        }
        if now_millis() - before > 3 * STEP.as_millis() as i64 {
            tracing::info!("系统刚刚唤醒，重新连接");
            shared.network.send_modify(|count| *count += 1);
        }
    }
}

fn unseal_count(vault: &Vault, context: SealContext<'_>, text: &str) -> Result<u32, VaultError> {
    let sealed = BASE64_STANDARD
        .decode(text)
        .map_err(|_| VaultError::Decrypt)?;
    vault
        .unseal(context, &sealed)?
        .parse()
        .map_err(|_| VaultError::Decrypt)
}

fn status_of(err: &VaultError) -> Option<VaultStatus> {
    match err {
        VaultError::KeyStore(KeyStoreError::Locked(_)) => Some(VaultStatus::Locked),
        VaultError::KeyStore(KeyStoreError::Unavailable(_)) => Some(VaultStatus::Unavailable),
        VaultError::PassphraseRequired => Some(VaultStatus::PassphraseRequired),
        VaultError::KeyLost => Some(VaultStatus::KeyLost),
        _ => None,
    }
}

fn prepare_data_dir(dir: &Path) -> Result<PathBuf, EngineError> {
    std::fs::create_dir_all(dir).map_err(EngineError::DataDir)?;
    // 数据库含有邮件正文，其他本机用户不应能读取。
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(EngineError::DataDir)?;
    }
    Ok(dir.join("mail.db"))
}

async fn blocking<T, F>(f: F) -> Result<T, EngineError>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| EngineError::Interrupted)
}

#[cfg(test)]
mod tests {
    use ma_store::MemoryKeyStore;

    use super::*;

    #[tokio::test]
    async fn self_check_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let store: Arc<dyn KeyStore> = Arc::new(MemoryKeyStore::default());
        for expected in 1..=3 {
            let store = store.clone();
            let engine = Engine::open(dir.path(), move || Ok(store)).await.unwrap();
            assert_eq!(engine.vault_status(), VaultStatus::Unlocked);
            assert_eq!(engine.self_check().await.unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn keystore_problems_are_reported_and_recoverable() {
        let dir = tempfile::tempdir().unwrap();
        let store: Arc<dyn KeyStore> = Arc::new(MemoryKeyStore::default());
        let healthy = store.clone();
        let engine = Engine::open(dir.path(), move || Ok(healthy)).await.unwrap();
        engine.self_check().await.unwrap();

        let locked = || Err(KeyStoreError::Locked("test".into()));
        let engine = Engine::open(dir.path(), locked).await.unwrap();
        assert_eq!(engine.vault_status(), VaultStatus::Locked);
        assert!(matches!(
            engine.self_check().await,
            Err(EngineError::Locked)
        ));

        // 密钥库暂时锁定后恢复，原有数据仍能解密。
        let healthy = store.clone();
        let engine = Engine::open(dir.path(), move || Ok(healthy)).await.unwrap();
        assert_eq!(engine.self_check().await.unwrap(), 2);

        store.delete().unwrap();
        let engine = Engine::open(dir.path(), move || Ok(store)).await.unwrap();
        assert_eq!(engine.vault_status(), VaultStatus::KeyLost);
    }
}
