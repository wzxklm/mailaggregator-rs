//! 应用核心的唯一入口。不依赖界面框架，可以在没有窗口的后台进程中运行。

mod broker;

use std::{
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use ma_store::{
    Db, KeyStore, KeyStoreError, SealContext, StoreError, Vault, VaultError, VaultMeta,
    rusqlite::OptionalExtension,
};
use serde::Serialize;
use thiserror::Error;

pub use broker::{BrokerError, TokenBroker};
pub use ma_store;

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
}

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

#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

struct Inner {
    db: Db,
    vault: RwLock<Result<Vault, VaultStatus>>,
}

impl Engine {
    /// 打开数据目录。保险箱无法解锁不算失败，状态见 [`Engine::vault_status`]。
    ///
    /// `open_keystore` 可能因系统解锁提示而长时间阻塞，会在阻塞线程中调用。
    pub async fn open<F>(data_dir: &Path, open_keystore: F) -> Result<Self, EngineError>
    where
        F: FnOnce() -> Result<Arc<dyn KeyStore>, KeyStoreError> + Send + 'static,
    {
        let path = prepare_data_dir(data_dir)?;
        let db = blocking(move || Db::open(&path)).await??;

        let meta = db.read(|conn| Ok(VaultMeta::load(conn)?)).await?;
        let is_new = meta.is_none();
        let opened = blocking(move || {
            let store = open_keystore().map_err(VaultError::from)?;
            Vault::open(meta, store.as_ref())
        })
        .await?;
        let vault = match opened {
            Ok((vault, meta)) => {
                if is_new {
                    db.write(move |txn| Ok(meta.save(txn)?)).await?;
                }
                Ok(vault)
            }
            Err(err) => {
                let status = status_of(&err).ok_or(err)?;
                tracing::warn!(?status, "保险箱未解锁");
                Err(status)
            }
        };
        Ok(Self {
            inner: Arc::new(Inner {
                db,
                vault: RwLock::new(vault),
            }),
        })
    }

    pub fn vault_status(&self) -> VaultStatus {
        match self.vault() {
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
        let vault = self.vault().map_err(|_| EngineError::Locked)?;
        let count = self
            .inner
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

    fn vault(&self) -> Result<Vault, VaultStatus> {
        match self.inner.vault.read() {
            Ok(vault) => vault.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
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
