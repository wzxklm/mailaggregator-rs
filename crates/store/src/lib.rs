//! 持久化：SQLite 数据库与凭据保险箱。

pub mod accounts;
pub mod credentials;
mod db;
pub mod folders;
mod keystore;
pub mod messages;
pub mod settings;
mod vault;

pub use accounts::{Account, AccountSettings, AuthKind};
pub use credentials::CredentialField;
pub use db::{Db, StoreError};
pub use folders::{Cursor, FolderInfo};
pub use keystore::{KeyStore, KeyStoreError, MemoryKeyStore};
pub use messages::{
    AttachmentInfo, Body, BodyParts, MessageDetail, MessageInfo, MessageQuery, NewAttachment,
    NewMessage, Scope,
};
pub use vault::{
    Protection, SealContext, Vault, VaultError, VaultMeta, seal_with_passphrase,
    unseal_with_passphrase,
};

#[cfg(not(target_os = "android"))]
pub use keystore::os_keystore;
#[cfg(target_os = "android")]
pub use keystore::{AndroidContext, android_keystore};

pub use rusqlite;
