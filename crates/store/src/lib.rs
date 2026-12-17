//! 持久化：SQLite 数据库与凭据保险箱。

pub mod accounts;
pub mod credentials;
mod db;
mod keystore;
mod vault;

pub use accounts::{Account, AccountSettings, AuthKind};
pub use credentials::CredentialField;
pub use db::{Db, StoreError};
pub use keystore::{KeyStore, KeyStoreError, MemoryKeyStore};
pub use vault::{Protection, SealContext, Vault, VaultError, VaultMeta};

#[cfg(not(target_os = "android"))]
pub use keystore::os_keystore;
#[cfg(target_os = "android")]
pub use keystore::{AndroidContext, android_keystore};

pub use rusqlite;
