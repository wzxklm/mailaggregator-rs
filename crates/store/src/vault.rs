use std::fmt;

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::{
    Key, KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use rand::{TryRngCore, rngs::OsRng};
use rusqlite::{Connection, OptionalExtension, params};
use thiserror::Error;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::keystore::{KeyStore, KeyStoreError};

const NONCE_LEN: usize = 24;
const SALT_LEN: usize = 16;
const CHECK_TEXT: &[u8] = b"mailaggregator-vault-v1";

#[derive(Debug, Error)]
pub enum VaultError {
    #[error(transparent)]
    KeyStore(#[from] KeyStoreError),
    /// 数据库里有加密数据，但对应的主密钥已经不在。
    /// 需要用户重新登录，绝不能悄悄生成新密钥。
    #[error("主密钥已丢失，已保存的凭据无法解密")]
    KeyLost,
    #[error("需要输入主密码")]
    PassphraseRequired,
    #[error("主密码不正确")]
    WrongPassphrase,
    #[error("数据无法解密")]
    Decrypt,
    #[error("加密操作失败")]
    Crypto,
    #[error("写入密钥库后读回的内容不一致")]
    VerifyFailed,
}

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct MasterKey([u8; 32]);

impl MasterKey {
    pub fn generate() -> Result<Self, VaultError> {
        Ok(Self(random()?))
    }

    pub fn from_slice(bytes: &[u8]) -> Option<Self> {
        bytes.try_into().ok().map(Self)
    }

    pub(crate) fn expose(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MasterKey(***)")
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Protection {
    /// 主密钥存放在系统密钥库。
    Os,
    /// 主密钥由用户的主密码包裹，存放在数据库。
    Passphrase,
}

/// 数据库中的保险箱标记，用来区分“首次使用”和“密钥丢失”。
#[derive(Clone, Debug)]
pub struct VaultMeta {
    pub key_id: String,
    pub protection: Protection,
    check_value: Vec<u8>,
    salt: Option<Vec<u8>>,
    wrapped_key: Option<Vec<u8>>,
}

impl VaultMeta {
    pub fn load(conn: &Connection) -> rusqlite::Result<Option<Self>> {
        conn.query_row(
            "SELECT key_id, protection, check_value, salt, wrapped_key FROM vault_meta WHERE id = 1",
            [],
            |row| {
                let protection: String = row.get(1)?;
                Ok(Self {
                    key_id: row.get(0)?,
                    protection: match protection.as_str() {
                        "passphrase" => Protection::Passphrase,
                        _ => Protection::Os,
                    },
                    check_value: row.get(2)?,
                    salt: row.get(3)?,
                    wrapped_key: row.get(4)?,
                })
            },
        )
        .optional()
    }

    pub fn save(&self, conn: &Connection) -> rusqlite::Result<()> {
        let protection = match self.protection {
            Protection::Os => "os",
            Protection::Passphrase => "passphrase",
        };
        conn.execute(
            "INSERT OR REPLACE INTO vault_meta
             (id, key_id, protection, check_value, salt, wrapped_key)
             VALUES (1, ?1, ?2, ?3, ?4, ?5)",
            params![
                self.key_id,
                protection,
                self.check_value,
                self.salt,
                self.wrapped_key
            ],
        )?;
        Ok(())
    }
}

/// 密文绑定的位置。把密文挪到别的账号或字段后将无法解密。
#[derive(Clone, Copy, Debug)]
pub struct SealContext<'a> {
    pub scope: &'a str,
    pub id: i64,
    pub field: &'a str,
}

impl SealContext<'_> {
    fn aad(&self, key_id: &str) -> Vec<u8> {
        // 长度前缀保证不同字段的拼接不会产生相同结果。
        let mut aad = Vec::new();
        for part in [key_id, self.scope, &self.id.to_string(), self.field] {
            aad.extend((part.len() as u32).to_le_bytes());
            aad.extend(part.as_bytes());
        }
        aad
    }
}

/// 已解锁的保险箱。
#[derive(Clone)]
pub struct Vault {
    key: MasterKey,
    key_id: String,
}

impl fmt::Debug for Vault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Vault")
            .field("key_id", &self.key_id)
            .finish_non_exhaustive()
    }
}

impl Vault {
    /// 用系统密钥库打开保险箱；首次使用时创建。
    ///
    /// 返回的元数据需要由调用者写入数据库。
    /// 只有数据库没有标记**且**密钥库明确回答没有条目时才会生成新密钥。
    pub fn open(
        meta: Option<VaultMeta>,
        store: &dyn KeyStore,
    ) -> Result<(Self, VaultMeta), VaultError> {
        let loaded = match store.load() {
            Err(KeyStoreError::Corrupt(reason)) => {
                tracing::warn!(reason, "密钥库条目损坏");
                return Err(VaultError::KeyLost);
            }
            other => other?,
        };
        match (meta, loaded) {
            (Some(meta), _) if meta.protection == Protection::Passphrase => {
                Err(VaultError::PassphraseRequired)
            }
            (Some(meta), Some(key)) => {
                let vault = Self {
                    key,
                    key_id: meta.key_id.clone(),
                };
                vault
                    .verify(&meta.check_value)
                    .map_err(|_| VaultError::KeyLost)?;
                Ok((vault, meta))
            }
            (Some(_), None) => Err(VaultError::KeyLost),
            // 数据库是新的，但密钥还在（例如用户删除了数据库）：继续使用它。
            (None, Some(key)) => Self::with_new_meta(key, Protection::Os),
            (None, None) => {
                let key = MasterKey::generate()?;
                store.save(&key)?;
                let saved = store.load()?.ok_or(VaultError::VerifyFailed)?;
                if saved.expose() != key.expose() {
                    return Err(VaultError::VerifyFailed);
                }
                Self::with_new_meta(key, Protection::Os)
            }
        }
    }

    /// 创建由主密码保护的保险箱，用于没有系统密钥库的环境。
    pub fn create_with_passphrase(passphrase: &str) -> Result<(Self, VaultMeta), VaultError> {
        let (vault, mut meta) =
            Self::with_new_meta(MasterKey::generate()?, Protection::Passphrase)?;
        let salt: [u8; SALT_LEN] = random()?;
        let wrapping = derive(passphrase, &salt)?;
        meta.wrapped_key = Some(encrypt(
            &wrapping,
            meta.key_id.as_bytes(),
            vault.key.expose(),
        )?);
        meta.salt = Some(salt.to_vec());
        Ok((vault, meta))
    }

    pub fn open_with_passphrase(meta: &VaultMeta, passphrase: &str) -> Result<Self, VaultError> {
        let (Some(salt), Some(wrapped)) = (&meta.salt, &meta.wrapped_key) else {
            return Err(VaultError::KeyLost);
        };
        let wrapping = derive(passphrase, salt)?;
        let bytes = decrypt(&wrapping, meta.key_id.as_bytes(), wrapped)
            .map_err(|_| VaultError::WrongPassphrase)?;
        let vault = Self {
            key: MasterKey::from_slice(&bytes).ok_or(VaultError::KeyLost)?,
            key_id: meta.key_id.clone(),
        };
        vault
            .verify(&meta.check_value)
            .map_err(|_| VaultError::KeyLost)?;
        Ok(vault)
    }

    pub fn seal(&self, context: SealContext<'_>, plaintext: &str) -> Result<Vec<u8>, VaultError> {
        encrypt(&self.key, &context.aad(&self.key_id), plaintext.as_bytes())
    }

    pub fn unseal(
        &self,
        context: SealContext<'_>,
        sealed: &[u8],
    ) -> Result<Zeroizing<String>, VaultError> {
        let bytes = decrypt(&self.key, &context.aad(&self.key_id), sealed)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| VaultError::Decrypt)?;
        Ok(Zeroizing::new(text.to_owned()))
    }

    fn with_new_meta(
        key: MasterKey,
        protection: Protection,
    ) -> Result<(Self, VaultMeta), VaultError> {
        let id: [u8; 8] = random()?;
        let key_id: String = id.iter().map(|b| format!("{b:02x}")).collect();
        let check_value = encrypt(&key, key_id.as_bytes(), CHECK_TEXT)?;
        let vault = Self {
            key,
            key_id: key_id.clone(),
        };
        let meta = VaultMeta {
            key_id,
            protection,
            check_value,
            salt: None,
            wrapped_key: None,
        };
        Ok((vault, meta))
    }

    fn verify(&self, check_value: &[u8]) -> Result<(), VaultError> {
        let text = decrypt(&self.key, self.key_id.as_bytes(), check_value)?;
        if text.as_slice() == CHECK_TEXT {
            Ok(())
        } else {
            Err(VaultError::Decrypt)
        }
    }
}

/// 用口令加密一段独立的数据，例如导出文件。结果包含盐，与 [`unseal_with_passphrase`] 配对使用。
pub fn seal_with_passphrase(
    passphrase: &str,
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, VaultError> {
    let salt: [u8; SALT_LEN] = random()?;
    let key = derive(passphrase, &salt)?;
    Ok([salt.as_slice(), &encrypt(&key, aad, plaintext)?].concat())
}

/// 口令错误与数据被改动无法区分，都返回 [`VaultError::WrongPassphrase`]。
pub fn unseal_with_passphrase(
    passphrase: &str,
    aad: &[u8],
    sealed: &[u8],
) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    let (salt, body) = sealed
        .split_at_checked(SALT_LEN)
        .ok_or(VaultError::WrongPassphrase)?;
    let key = derive(passphrase, salt)?;
    decrypt(&key, aad, body).map_err(|_| VaultError::WrongPassphrase)
}

fn random<const N: usize>() -> Result<[u8; N], VaultError> {
    let mut bytes = [0u8; N];
    OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|_| VaultError::Crypto)?;
    Ok(bytes)
}

fn derive(passphrase: &str, salt: &[u8]) -> Result<MasterKey, VaultError> {
    let params = Params::new(64 * 1024, 3, 1, Some(32)).map_err(|_| VaultError::Crypto)?;
    let mut key = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(passphrase.as_bytes(), salt, &mut key)
        .map_err(|_| VaultError::Crypto)?;
    Ok(MasterKey(key))
}

fn encrypt(key: &MasterKey, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, VaultError> {
    let nonce: [u8; NONCE_LEN] = random()?;
    let cipher = XChaCha20Poly1305::new(Key::from_slice(key.expose()));
    let payload = Payload {
        msg: plaintext,
        aad,
    };
    let body = cipher
        .encrypt(XNonce::from_slice(&nonce), payload)
        .map_err(|_| VaultError::Crypto)?;
    Ok([nonce.as_slice(), &body].concat())
}

fn decrypt(key: &MasterKey, aad: &[u8], sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    let (nonce, body) = sealed
        .split_at_checked(NONCE_LEN)
        .ok_or(VaultError::Decrypt)?;
    let cipher = XChaCha20Poly1305::new(Key::from_slice(key.expose()));
    cipher
        .decrypt(XNonce::from_slice(nonce), Payload { msg: body, aad })
        .map(Zeroizing::new)
        .map_err(|_| VaultError::Decrypt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryKeyStore;

    #[test]
    fn passphrase_blob_round_trip() {
        let sealed = seal_with_passphrase("pass phrase", b"ctx", b"secret data").unwrap();
        assert!(!sealed.windows(6).any(|w| w == b"secret"));
        let opened = unseal_with_passphrase("pass phrase", b"ctx", &sealed).unwrap();
        assert_eq!(opened.as_slice(), b"secret data");
        // 同样的内容每次加密结果不同。
        assert_ne!(
            sealed,
            seal_with_passphrase("pass phrase", b"ctx", b"secret data").unwrap()
        );

        let wrong = |result: Result<Zeroizing<Vec<u8>>, VaultError>| {
            matches!(result, Err(VaultError::WrongPassphrase))
        };
        assert!(wrong(unseal_with_passphrase("other", b"ctx", &sealed)));
        assert!(wrong(unseal_with_passphrase(
            "pass phrase",
            b"other",
            &sealed
        )));
        let mut tampered = sealed.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert!(wrong(unseal_with_passphrase(
            "pass phrase",
            b"ctx",
            &tampered
        )));
        assert!(wrong(unseal_with_passphrase(
            "pass phrase",
            b"ctx",
            &sealed[..10]
        )));
    }

    const PASSWORD: SealContext<'static> = SealContext {
        scope: "account",
        id: 1,
        field: "password",
    };

    struct FailingStore(fn() -> KeyStoreError);

    impl KeyStore for FailingStore {
        fn load(&self) -> Result<Option<MasterKey>, KeyStoreError> {
            Err((self.0)())
        }
        fn save(&self, _: &MasterKey) -> Result<(), KeyStoreError> {
            panic!("密钥库出错时绝不能写入新密钥");
        }
        fn delete(&self) -> Result<(), KeyStoreError> {
            Ok(())
        }
    }

    #[test]
    fn first_open_creates_key_and_second_open_decrypts() {
        let store = MemoryKeyStore::default();
        let (vault, meta) = Vault::open(None, &store).unwrap();
        let sealed = vault.seal(PASSWORD, "密码 secret").unwrap();
        let (again, _) = Vault::open(Some(meta), &store).unwrap();
        assert_eq!(*again.unseal(PASSWORD, &sealed).unwrap(), "密码 secret");
    }

    #[test]
    fn missing_key_with_existing_meta_is_key_lost_and_not_regenerated() {
        let store = MemoryKeyStore::default();
        let (_, meta) = Vault::open(None, &store).unwrap();
        store.delete().unwrap();
        let err = Vault::open(Some(meta), &store).unwrap_err();
        assert!(matches!(err, VaultError::KeyLost));
        assert!(store.load().unwrap().is_none(), "不能悄悄生成新密钥");
    }

    #[test]
    fn replaced_key_is_key_lost() {
        let store = MemoryKeyStore::default();
        let (_, meta) = Vault::open(None, &store).unwrap();
        store.save(&MasterKey::generate().unwrap()).unwrap();
        let err = Vault::open(Some(meta), &store).unwrap_err();
        assert!(matches!(err, VaultError::KeyLost));
    }

    #[test]
    fn locked_or_unavailable_store_never_creates_key() {
        let locked = FailingStore(|| KeyStoreError::Locked("x".into()));
        let err = Vault::open(None, &locked).unwrap_err();
        assert!(matches!(
            err,
            VaultError::KeyStore(KeyStoreError::Locked(_))
        ));
        let missing = FailingStore(|| KeyStoreError::Unavailable("x".into()));
        let err = Vault::open(None, &missing).unwrap_err();
        assert!(matches!(
            err,
            VaultError::KeyStore(KeyStoreError::Unavailable(_))
        ));
    }

    #[test]
    fn ciphertext_is_bound_to_its_location() {
        let (vault, _) = Vault::open(None, &MemoryKeyStore::default()).unwrap();
        let sealed = vault.seal(PASSWORD, "secret").unwrap();
        for other in [
            SealContext { id: 2, ..PASSWORD },
            SealContext {
                field: "refresh_token",
                ..PASSWORD
            },
            SealContext {
                scope: "totp",
                ..PASSWORD
            },
        ] {
            assert!(matches!(
                vault.unseal(other, &sealed),
                Err(VaultError::Decrypt)
            ));
        }
        assert!(vault.unseal(PASSWORD, &sealed[..10]).is_err());
    }

    #[test]
    fn passphrase_vault_round_trip_through_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        drop(crate::Db::open(&path).unwrap());
        let conn = Connection::open(&path).unwrap();

        let (vault, meta) = Vault::create_with_passphrase("correct horse").unwrap();
        let sealed = vault.seal(PASSWORD, "secret").unwrap();
        meta.save(&conn).unwrap();

        let meta = VaultMeta::load(&conn).unwrap().unwrap();
        assert_eq!(meta.protection, Protection::Passphrase);
        assert!(matches!(
            Vault::open_with_passphrase(&meta, "wrong"),
            Err(VaultError::WrongPassphrase)
        ));
        let vault = Vault::open_with_passphrase(&meta, "correct horse").unwrap();
        assert_eq!(*vault.unseal(PASSWORD, &sealed).unwrap(), "secret");
    }

    #[test]
    fn debug_output_hides_key() {
        let (vault, _) = Vault::open(None, &MemoryKeyStore::default()).unwrap();
        assert!(!format!("{vault:?}").contains("key:"));
        assert_eq!(format!("{:?}", vault.key), "MasterKey(***)");
    }
}
