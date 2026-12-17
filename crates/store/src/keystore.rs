use std::sync::{Arc, Mutex};

use base64::{Engine, prelude::BASE64_STANDARD};
use keyring_core::{CredentialStore, Entry, Error as KeyringError};
use thiserror::Error;
use zeroize::Zeroizing;

use crate::vault::MasterKey;

#[cfg(target_os = "android")]
pub use android_native_keyring_store::AndroidContext;

const USER: &str = "master-key";

#[derive(Debug, Error)]
pub enum KeyStoreError {
    /// 密钥库存在，但当前被锁定或拒绝访问。稍后可以重试。
    #[error("系统密钥库已锁定：{0}")]
    Locked(String),
    /// 没有可用的密钥库，例如 Linux 上没有 Secret Service。
    #[error("系统密钥库不可用：{0}")]
    Unavailable(String),
    /// 条目存在但无法解读，视为密钥已丢失。
    #[error("密钥库中的主密钥已损坏：{0}")]
    Corrupt(String),
}

/// 存放唯一主密钥的位置。`load` 返回 `None` 只表示“没有条目”，
/// 是否可以新建密钥由 [`crate::Vault`] 结合数据库标记判断。
pub trait KeyStore: Send + Sync {
    fn load(&self) -> Result<Option<MasterKey>, KeyStoreError>;
    fn save(&self, key: &MasterKey) -> Result<(), KeyStoreError>;
    fn delete(&self) -> Result<(), KeyStoreError>;
}

struct KeyringStore {
    store: Arc<CredentialStore>,
    service: String,
}

impl KeyringStore {
    fn entry(&self) -> Result<Entry, KeyStoreError> {
        // 默认的 Enterprise 持久化会随域账户漫游，这里限定在本机。
        #[cfg(target_os = "windows")]
        let entry = Entry::new_in_store_with_modifiers(
            &self.store,
            &self.service,
            USER,
            &std::collections::HashMap::from([("persistence", "local")]),
        );
        #[cfg(not(target_os = "windows"))]
        let entry = Entry::new_in_store(&self.store, &self.service, USER);
        entry.map_err(classify)
    }
}

impl KeyStore for KeyringStore {
    fn load(&self) -> Result<Option<MasterKey>, KeyStoreError> {
        // 以 base64 文本保存，因为 KWallet 只能可靠处理 UTF-8。
        let text = match self.entry()?.get_password() {
            Ok(text) => Zeroizing::new(text),
            Err(KeyringError::NoEntry) => return Ok(None),
            Err(err) => return Err(classify(err)),
        };
        let bytes = BASE64_STANDARD
            .decode(text.trim())
            .map(Zeroizing::new)
            .map_err(|_| KeyStoreError::Corrupt("不是有效的 base64".into()))?;
        MasterKey::from_slice(&bytes)
            .map(Some)
            .ok_or_else(|| KeyStoreError::Corrupt("长度不正确".into()))
    }

    fn save(&self, key: &MasterKey) -> Result<(), KeyStoreError> {
        let text = Zeroizing::new(BASE64_STANDARD.encode(key.expose()));
        self.entry()?.set_password(&text).map_err(classify)
    }

    fn delete(&self) -> Result<(), KeyStoreError> {
        match self.entry()?.delete_credential() {
            Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
            Err(err) => Err(classify(err)),
        }
    }
}

fn classify(err: KeyringError) -> KeyStoreError {
    match err {
        KeyringError::NoStorageAccess(_) => KeyStoreError::Locked(err.to_string()),
        KeyringError::BadEncoding(_)
        | KeyringError::BadDataFormat(..)
        | KeyringError::BadStoreFormat(_)
        | KeyringError::Ambiguous(_) => KeyStoreError::Corrupt(describe(&err)),
        other => KeyStoreError::Unavailable(describe(&other)),
    }
}

/// 只给出错误类别。部分错误变体携带原始数据，不能写进日志。
fn describe(err: &KeyringError) -> String {
    match err {
        KeyringError::BadEncoding(_) => "编码无效".into(),
        KeyringError::BadDataFormat(_, source) => format!("数据无法解密：{source}"),
        KeyringError::Ambiguous(entries) => format!("找到 {} 个同名条目", entries.len()),
        other => other.to_string(),
    }
}

/// 打开桌面系统的密钥库。调用可能因解锁提示而长时间阻塞，
/// 必须放在阻塞线程里执行。
#[cfg(not(target_os = "android"))]
pub fn os_keystore(service: &str) -> Result<Arc<dyn KeyStore>, KeyStoreError> {
    #[cfg(target_os = "linux")]
    let store: Arc<CredentialStore> = {
        let config = std::collections::HashMap::from([("connect-timeout", "5")]);
        dbus_secret_service_keyring_store::Store::new_with_configuration(&config)
            .map_err(|err| KeyStoreError::Unavailable(describe(&err)))?
    };
    #[cfg(target_os = "macos")]
    let store: Arc<CredentialStore> =
        apple_native_keyring_store::keychain::Store::new().map_err(classify)?;
    #[cfg(target_os = "windows")]
    let store: Arc<CredentialStore> =
        windows_native_keyring_store::Store::new().map_err(classify)?;

    Ok(Arc::new(KeyringStore {
        store,
        service: service.to_owned(),
    }))
}

/// 用应用级 Context 打开 Android Keystore。不经过 `ndk_context`，
/// 因此没有 Activity 的后台进程也能使用。
#[cfg(target_os = "android")]
pub fn android_keystore(
    context: AndroidContext,
    service: &str,
) -> Result<Arc<dyn KeyStore>, KeyStoreError> {
    use android_native_keyring_store::by_store::store::{Store, StoreConfig};

    let store: Arc<CredentialStore> =
        Store::new_with_context(context, StoreConfig::default()).map_err(classify)?;
    Ok(Arc::new(KeyringStore {
        store,
        service: service.to_owned(),
    }))
}

/// 只在内存中保存密钥，用于测试，以及用户选择“仅本次会话”时。
#[derive(Default)]
pub struct MemoryKeyStore {
    key: Mutex<Option<MasterKey>>,
}

impl KeyStore for MemoryKeyStore {
    fn load(&self) -> Result<Option<MasterKey>, KeyStoreError> {
        Ok(self.lock()?.clone())
    }

    fn save(&self, key: &MasterKey) -> Result<(), KeyStoreError> {
        *self.lock()? = Some(key.clone());
        Ok(())
    }

    fn delete(&self) -> Result<(), KeyStoreError> {
        *self.lock()? = None;
        Ok(())
    }
}

impl MemoryKeyStore {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Option<MasterKey>>, KeyStoreError> {
        self.key
            .lock()
            .map_err(|_| KeyStoreError::Unavailable("内部锁已损坏".into()))
    }
}
